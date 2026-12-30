//! Поддельный Конфигуратор для `infobase create`: `CREATEINFOBASE File='<путь>'` заводит в
//! каталоге `1Cv8.1CD` с текстом `new` и `1Cv8.1CL`; при `V8_RUNNER_FAKE_CREATE_FAIL` — только
//! `1Cv8.1CD` с текстом `partial` и код выхода 1. `/UseTemplate` и `/RestoreIB` копируют
//! байты входного файла в `1Cv8.1CD`. Остальные вызовы отвечают нулём.

mod command_file;

use std::path::PathBuf;

fn restore_companions(dir: &std::path::Path) {
    for directory in ["1Cv8Log", "1Cv8FTxt"] {
        std::fs::create_dir(dir.join(directory)).expect("restore companion directory");
    }
    for (path, bytes) in [
        ("1Cv8.1CL", "restore lock"),
        ("1Cv8snc.1CD", "restore sessions"),
        ("1Cv8tmp.1CD.cfl", "restore temporary state"),
        ("1Cv8Log/1Cv8.lgf", "restore event log"),
        ("1Cv8FTxt/1Cv8.dat", "restore full text index"),
    ] {
        std::fs::write(dir.join(path), bytes).expect("restore companion");
    }
}

fn main() {
    let arguments: Vec<String> = command_file::read()
        .into_iter()
        .map(|arg| arg.into_string().expect("UTF-8 fixture argument"))
        .collect();
    if let Some(calls) = std::env::var_os("V8_RUNNER_FAKE_PLATFORM_CALLS") {
        use std::io::Write as _;
        let mut calls = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(calls)
            .expect("call log");
        writeln!(calls, "{arguments:?}").expect("record call");
    }
    let value_after = |key: &str| {
        arguments
            .windows(2)
            .find(|pair| pair[0].eq_ignore_ascii_case(key))
            .map(|pair| pair[1].as_str())
    };
    if let Some(image) = value_after("/RestoreIB") {
        let path = value_after("/F")
            .or_else(|| {
                let value = value_after("/IBConnectionString")?.strip_prefix("File=")?;
                if let Some(quoted) = value.strip_prefix('"') {
                    return quoted.split_once('"').map(|(path, _)| path);
                }
                value.split(';').next()
            })
            .expect("a file restore target");
        let dir = PathBuf::from(path);
        if let Ok(log) = std::env::var("V8_RUNNER_FAKE_RESTORE_OUT") {
            let file = value_after("/Out").expect("Designer /Out");
            std::fs::write(file, log).expect("write /Out");
        }
        if let Ok(message) = std::env::var("V8_RUNNER_FAKE_RESTORE_STDIO") {
            println!("{message}");
            eprintln!("{message}");
        }
        if let Ok(code) = std::env::var("V8_RUNNER_FAKE_RESTORE_EXIT") {
            if std::env::var_os("V8_RUNNER_FAKE_RESTORE_PARTIAL").is_some() {
                std::fs::create_dir_all(&dir).expect("partial infobase dir");
                std::fs::write(dir.join("1Cv8.1CD"), b"partial").expect("partial base");
                if std::env::var_os("V8_RUNNER_FAKE_RESTORE_COMPANIONS").is_some() {
                    restore_companions(&dir);
                }
            }
            std::process::exit(code.parse().expect("fixture exit code"));
        }
        std::fs::create_dir_all(&dir).expect("infobase dir");
        std::fs::copy(image, dir.join("1Cv8.1CD")).expect("restore DT");
        if std::env::var_os("V8_RUNNER_FAKE_RESTORE_COMPANIONS").is_some() {
            restore_companions(&dir);
        }
        rendezvous("V8_RUNNER_FAKE_RESTORE_RENDEZVOUS");
        return;
    }
    let Some(at) = arguments.iter().position(|arg| arg == "CREATEINFOBASE") else {
        return;
    };
    rendezvous("V8_RUNNER_FAKE_CREATE_RENDEZVOUS");
    let connection = &arguments[at + 1];
    let path = connection
        .strip_prefix("File='")
        .and_then(|rest| rest.split('\'').next())
        .expect("a file connection");
    let dir = PathBuf::from(path);
    std::fs::create_dir_all(&dir).expect("infobase dir");
    if std::env::var_os("V8_RUNNER_FAKE_CREATE_FAIL").is_some() {
        std::fs::write(dir.join("1Cv8.1CD"), "partial").expect("partial base");
        eprintln!("fake create failed");
        std::process::exit(1);
    }
    if let Some(template) = value_after("/UseTemplate") {
        std::fs::copy(template, dir.join("1Cv8.1CD")).expect("load CF template");
    } else {
        std::fs::write(dir.join("1Cv8.1CD"), "new").expect("new base");
    }
    std::fs::write(dir.join("1Cv8.1CL"), "new log").expect("new log");
}

fn rendezvous(variable: &str) {
    if let Ok(address) = std::env::var(variable) {
        use std::io::Read as _;
        use std::net::TcpStream;
        use std::time::Duration;

        let address = address.parse().expect("loopback rendezvous address");
        let mut stream =
            TcpStream::connect_timeout(&address, Duration::from_secs(5)).expect("signal the test");
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut released = [0];
        stream.read_exact(&mut released).expect("wait for the test");
        assert_eq!(released, *b"1");
    }
}
