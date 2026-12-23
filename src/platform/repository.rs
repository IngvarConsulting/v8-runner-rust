//! Read-only 1C configuration repository client. The two endpoints use the same CRS calls.
//! Wire reference: https://github.com/aliferovalex/crs-tools/tree/09807badb63fc684701b001a68d484af04f45ecc/src/crs_tools/repository
mod file;
mod reply;
mod transport;

use quick_xml::escape::escape;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use transport::Endpoint;

#[derive(Debug, PartialEq)]
pub(crate) enum Failure {
    Connection,
    FileUnavailable,
    FileChanged,
    FileFormat,
    MissingPassword,
    Authentication,
    Forbidden,
    Rejected,
    Invalid,
    Cancelled,
    Timeout,
}

#[derive(PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub(crate) struct Lock {
    pub object_id: String,
    pub name: String,
    pub owner: String,
    pub captured_at: String,
}

pub(crate) enum Repository<'a> {
    Directory(&'a std::path::Path),
    Server(Server<'a>),
}

pub(crate) struct Server<'a> {
    endpoint: Endpoint,
    alias: String,
    version: Option<&'a str>,
}

impl<'a> Repository<'a> {
    pub fn new(address: &'a str, version: &'a str) -> Result<Self, &'static str> {
        if version.split('.').count() != 4
            || !version
                .split('.')
                .all(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err("Use a full --platform-version such as 8.5.4.2028");
        }
        Self::from_address(address, Some(version))
    }

    // A configured executable may lack build metadata. Designer can still run,
    // but a follow-up CRS read must never guess the protocol version.
    pub fn from_address(address: &'a str, version: Option<&'a str>) -> Result<Self, &'static str> {
        if address.trim().is_empty() || address.chars().any(char::is_control) {
            return Err("Expected a repository directory or server address");
        }
        let drive = address
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
            && matches!(address.as_bytes().get(1..3), Some(b":\\" | b":/"));
        if !address.contains(':') || (drive && !address.contains("://")) {
            return Ok(Self::Directory(std::path::Path::new(address)));
        }
        if !address.contains("://") {
            return Err("Use tcp:// or http:// for a repository server");
        }
        let (endpoint, alias) = Endpoint::parse(address)
            .ok_or("Use tcp://host[:port]/repo or http://host/path/storage.1ccr/repo without credentials, query or fragment")?;
        Ok(Self::Server(Server {
            endpoint,
            alias,
            version,
        }))
    }

    pub fn locks(&self, login: &str, cancel: CancellationToken) -> Result<Vec<Lock>, Failure> {
        let mut rows = match self {
            Self::Directory(path) => file::locks(path, &cancel),
            Self::Server(server) => {
                let password = std::env::var(crate::platform::secrets::REPOSITORY_PASSWORD_ENV)
                    .map_err(|_| Failure::MissingPassword)?;
                server.locks(login, &password, cancel)
            }
        }?;
        rows.sort_unstable_by(|a, b| (&a.name, &a.object_id).cmp(&(&b.name, &b.object_id)));
        Ok(rows)
    }
}

impl Server<'_> {
    fn locks(
        &self,
        login: &str,
        password: &str,
        cancel: CancellationToken,
    ) -> Result<Vec<Lock>, Failure> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Failure::Connection)?;
        let result = runtime.block_on(async {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(Failure::Cancelled),
                result = tokio::time::timeout(Duration::from_secs(60),self.read(login,password)) => result.map_err(|_| Failure::Timeout)?,
            }
        });
        // A cancelled DNS lookup may still be blocked in the system resolver.
        // Dropping the runtime here would wait past the command deadline.
        runtime.shutdown_background();
        result
    }

    async fn read(&self, login: &str, password: &str) -> Result<Vec<Lock>, Failure> {
        // The CRS wire format mandates this representation. Never store or log it.
        let build = self.version.ok_or(Failure::Invalid)?;
        let mut digest = md5::Context::new();
        for unit in password.encode_utf16() {
            digest.consume(unit.to_le_bytes());
        }
        let auth = format!(
            r#"<crs:auth user="{}" password="{:x}"/>"#,
            escape(login),
            digest.finalize()
        );
        let bind = format!(r#"<crs:bind bindID="{}"/>"#, Uuid::new_v4());
        let call = |method: &str, binding: &str, params: &str| {
            let body = format!(
                r#"<?xml version="1.0" encoding="utf-8"?><crs:call xmlns:crs="http://v8.1c.ru/8.2/crs" alias="{}" name="{method}" version="{}">{auth}{binding}<crs:params>{params}</crs:params></crs:call>"#,
                escape(&self.alias),
                build
            );
            self.endpoint.send(body)
        };
        reply::login(&call("DevDepot_depotInfo", "", "").await?)?;
        let stats = call(
            "DevDepot_devObjectsStatistic",
            &bind,
            r#"<crs:objRefs/><crs:removed value="false"/>"#,
        )
        .await?;
        let (held, owners) = reply::statistics(&stats)?;
        drop(stats);
        let mut batches = BTreeMap::<u64, HashMap<Uuid, Lock>>::new();
        for row in held {
            let owner = owners.get(&row.owner).ok_or(Failure::Invalid)?;
            let lock = Lock {
                object_id: row.id.to_string(),
                name: String::new(),
                owner: owner.clone(),
                captured_at: row.date,
            };
            batches.entry(row.version).or_default().insert(row.id, lock);
        }
        let mut locks = Vec::new();
        for (version, mut batch) in batches {
            let params = if build.starts_with("8.3.25.") {
                format!("<crs:verNum>{version}</crs:verNum>")
            } else {
                format!(r#"<crs:verNum value="{version}"/>"#)
            };
            let body = call("DevDepot_versionObjects", &bind, &params).await?;
            reply::names(&body, version, &mut batch)?;
            locks.extend(batch.into_values());
        }
        Ok(locks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_interrupts_waiting_for_the_repository() {
        for scheme in ["tcp", "http"] {
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let path = if scheme == "tcp" {
                "/repo"
            } else {
                "/path/main.1ccr/repo"
            };
            let address = format!("{scheme}://{}{path}", server.local_addr().unwrap());
            let Repository::Server(client) = Repository::new(&address, "8.5.4.2028").unwrap()
            else {
                panic!("expected a server");
            };
            let token = CancellationToken::new();
            std::thread::scope(|scope| {
                let read = scope.spawn(|| client.locks("reader", "sample", token.clone()));
                server.set_nonblocking(true).unwrap();
                let start = std::time::Instant::now();
                let _socket = loop {
                    if let Ok(pair) = server.accept() {
                        break pair;
                    }
                    if start.elapsed() > Duration::from_secs(5) || read.is_finished() {
                        token.cancel();
                        panic!("repository client did not connect");
                    }
                    std::thread::sleep(Duration::from_millis(2));
                };
                token.cancel();
                assert!(matches!(read.join().unwrap(), Err(Failure::Cancelled)));
            });
        }
    }
}
