//! Synthetic CRS exchanges on loopback, without a platform installation or project.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Output};
use std::thread;
use std::time::Duration;

use serde_json::Value;

const PASSWORD: &str = "test-env-secret";
const ID: &str = "00000000-0000-4000-8000-000000000001";
const OWNER: &str = "00000000-0000-4000-8000-000000000002";
const END: [u8; 4] = [0x66, 0x53, 0xb2, 0xa6];

fn command(dir: &std::path::Path, address: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_v8-runner"));
    cmd.current_dir(dir)
        .args([
            "repo",
            "locks",
            address,
            "--login",
            "Reader",
            "--platform-version",
            "8.5.4.2028",
        ])
        .env_remove("V8TR_CONFIG")
        .env_remove("V8TR_ACTION_LOG_FILE")
        .env("V8_RUNNER_REPO_PASSWORD", PASSWORD);
    cmd
}

fn json(output: Output) -> Value {
    for bytes in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(bytes).contains(PASSWORD));
    }
    let data: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
    assert_eq!(data["command"], "repo locks");
    assert_eq!(data["ok"], output.status.success());
    data
}

#[test]
fn preview_needs_no_project_password_or_connection() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("v8project.yaml"), "[broken").unwrap();
    for addr in [
        "./local",
        r"C:\projects\repo",
        r"\\share\folder\repo",
        "tcp://localhost:1/repo",
        "http://localhost:1/path/storage.1ccr/repo",
    ] {
        let result = json(
            command(temp.path(), addr)
                .env_remove("V8_RUNNER_REPO_PASSWORD")
                .args(["--dry-run", "--json-message"])
                .output()
                .unwrap(),
        );
        assert_eq!(result["ok"], true);
        assert_eq!(result["data"]["dry_run"], true);
        assert!(result["data"].get("provider_dispatched").is_none());
        assert_eq!(result["data"].get("locks"), Some(&Value::Null));
    }
    for addr in [
        "file:///local",
        "https://host/repo",
        "tcp:/repo",
        "tcp://Reader:test-env-secret@localhost/repo",
        "http://localhost/storage.1ccr/repo?password=test-env-secret",
    ] {
        let result = json(
            command(temp.path(), addr)
                .args(["--dry-run", "--json-message"])
                .output()
                .unwrap(),
        );
        assert_eq!(result["error"]["code"], "invalid_argument");
    }
}

fn xml(content: &str) -> String {
    format!(
        r#"<call_return xmlns="http://v8.1c.ru/8.2/crs"><ok value="true"/>{content}</call_return>"#
    )
}

fn serve(mut client: TcpStream, scheme: &str, code: u16, body: &str) -> String {
    client.set_nonblocking(false).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    if scheme == "tcp" {
        client.write_all(&[0x53, 0xf5, 0xc6, 0x1a, 0x7b]).unwrap();
    }
    let mut reader = BufReader::new(&client);
    let mut header = String::new();
    while !header.ends_with("\r\n\r\n") {
        assert!(reader.read_line(&mut header).unwrap() > 0);
    }
    let path = if scheme == "tcp" {
        "/"
    } else {
        "/path/storage.1ccr"
    };
    assert!(header.starts_with(&format!("POST {path} HTTP/1.1")));
    let len: usize = header
        .to_lowercase()
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .unwrap()
        .parse()
        .unwrap();
    let mut bytes = vec![0; len];
    reader.read_exact(&mut bytes).unwrap();
    if scheme == "tcp" {
        let mut end = [0; 4];
        reader.read_exact(&mut end).unwrap();
        assert_eq!(end, END);
    }
    let request = String::from_utf8(bytes).unwrap();
    assert!(request.contains(r#"user="Reader""#));
    assert!(request.contains(r#"alias="Тест""#));
    assert!(!request.contains(PASSWORD));
    let mut response = format!(
        "HTTP/1.1 {code} Response\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes();
    if scheme == "tcp" {
        response.extend_from_slice(&END);
    }
    client.write_all(&response).unwrap();
    request
}

fn run(scheme: &str, responses: Vec<(u16, String)>) -> Value {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = listener.local_addr().unwrap();
    let path = if scheme == "tcp" {
        ""
    } else {
        "/path/storage.1ccr"
    };
    let url = format!("{scheme}://{base}{path}/Тест");
    let temp = tempfile::tempdir().unwrap();
    let mut cmd = command(temp.path(), &url);
    cmd.args(["--filter-owner", "Alpha", "--json-message"]);
    let n = responses.len();
    let mut requests = Vec::new();
    let out = thread::scope(|scope| {
        let worker = scope.spawn(move || cmd.output().unwrap());
        listener.set_nonblocking(true).unwrap();
        let start = std::time::Instant::now();
        while !worker.is_finished()
            && start.elapsed() < Duration::from_secs(10)
            && requests.len() < n
        {
            if let Ok((stream, _)) = listener.accept() {
                let (code, body) = &responses[requests.len()];
                requests.push(serve(stream, scheme, *code, body));
            } else {
                thread::sleep(Duration::from_millis(2));
            }
        }
        drop(listener);
        worker.join().unwrap()
    });
    let result = json(out);
    assert_eq!(requests.len(), n, "{result}");
    for (request, method) in
        requests
            .iter()
            .zip(["depotInfo", "devObjectsStatistic", "versionObjects"])
    {
        assert!(request.contains(&format!("DevDepot_{method}")));
    }
    result
}

#[test]
fn locks_join_names_by_id_before_filtering_and_refuse_partial_data() {
    let held = format!(
        r#"<statMap><value><first value="{ID}"/><second><verNum value="7"/><revised value="true"/><revisorID value="{OWNER}"/><reviseDate value="2026-10-12T13:14:15"/></second></value></statMap>"#
    );
    let users = format!(
        r#"<users><value><first value="{OWNER}"/><second><info><id value="{OWNER}"/><name value="Alpha"/></info></second></value></users>"#
    );
    let objects = format!(
        r#"<objects><value><first value="1"/><second><info><_super><id value="{ID}"/></_super><name value="Товары &amp; Услуги"/><verNum value="7"/><removed value="false"/></info></second></value></objects>"#
    );
    for scheme in ["tcp", "http"] {
        let view = |users: &str, objects: &str| {
            run(
                scheme,
                vec![
                    (200, xml("<info/>")),
                    (200, xml(&format!("{held}{users}"))),
                    (200, xml(objects)),
                ],
            )
        };
        let good = view(&users, &objects);
        assert_eq!(
            good["data"]["locks"],
            serde_json::json!([{"name":"Товары & Услуги","object_id":ID,"owner":"Alpha","captured_at":"2026-10-12T13:14:15"}]),
            "{good}"
        );
        let other = users.replace("Alpha", "Other");
        assert_eq!(
            view(&other, &objects)["data"]["locks"],
            serde_json::json!([])
        );
        assert_eq!(
            view(&other, "<objects/>")["error"]["code"],
            "invalid_output"
        );
        let missing = run(scheme, vec![(200, xml("<info/>")), (200, xml(&held))]);
        assert_eq!(missing["error"]["code"], "invalid_output");
    }
}

#[test]
fn empty_and_failures_are_distinct_on_both_transports() {
    for scheme in ["tcp", "http"] {
        let unknown = run(
            scheme,
            vec![(200, format!("<call_exception>{PASSWORD}</call_exception>"))],
        );
        assert_eq!(unknown["error"]["code"], "platform_failure");
        for response in [
            "<call_exception>Access denied</call_exception>".to_owned(),
            xml("<exc value=\"Authentication failed\"/><statMap/>"),
            xml("<exception>Недостаточно прав</exception><statMap/>"),
            "<call_return><ok value=\"false\"/><statMap/></call_return>".to_owned(),
        ] {
            let rejected = run(scheme, vec![(200, xml("<info/>")), (200, response)]);
            assert_eq!(rejected["error"], unknown["error"], "{rejected}");
            assert!(rejected["data"].get("locks").is_none());
        }
        let denied = run(scheme, vec![(403, PASSWORD.to_owned())]);
        assert_eq!(denied["error"]["code"], "platform_failure");
        assert!(denied["error"]["message"]
            .as_str()
            .unwrap()
            .contains("denied"));
        for (status, code) in [(401, "credentials_rejected"), (503, "connection_failed")] {
            let result = run(scheme, vec![(status, PASSWORD.to_owned())]);
            assert_eq!(result["error"]["code"], code, "{result}");
        }
        let result = run(
            scheme,
            vec![(200, xml("<info/>")), (200, xml("<exc/><statMap/>"))],
        );
        assert_eq!(result["data"]["locks"], serde_json::json!([]), "{result}");
        for response in [
            xml(""),
            xml("<statMap><entry/></statMap>"),
            "<call_return><statMap>".to_owned(),
        ] {
            let result = run(scheme, vec![(200, xml("<info/>")), (200, response)]);
            assert_eq!(result["error"]["code"], "invalid_output", "{result}");
        }
    }
}

#[test]
fn network_locks_still_require_a_repository_password() {
    let tmp = tempfile::tempdir().unwrap();
    for url in [
        "tcp://localhost:1/repo",
        "http://localhost:1/storage.1ccr/repo",
    ] {
        let reply = json(
            command(tmp.path(), url)
                .env_remove("V8_RUNNER_REPO_PASSWORD")
                .arg("--json-message")
                .output()
                .unwrap(),
        );
        assert_eq!(reply["error"]["code"], "invalid_argument", "{reply}");
        assert!(reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("V8_RUNNER_REPO_PASSWORD"));
        assert_eq!(
            reply["data"],
            serde_json::json!({"message":reply["error"]["message"]})
        );
    }
}
