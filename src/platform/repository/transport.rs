use super::Failure;
use reqwest::Client;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use url::Url;

const LIMIT: usize = 64 * 1024 * 1024;
const HEADER_LIMIT: usize = 64 * 1024;
const END: [u8; 4] = [0x66, 0x53, 0xb2, 0xa6];

pub(super) enum Endpoint {
    Tcp(String, u16),
    Http(Url, Client),
}

impl Endpoint {
    pub fn parse(address: &str) -> Option<(Self, String)> {
        if address.chars().any(|ch| ch.is_control() || ch == '\\') || address.trim() != address {
            return None;
        }
        let mut url = Url::parse(address).ok()?;
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.port() == Some(0)
        {
            return None;
        }
        let host = url.host()?.to_string();
        let path = url.path();
        let (base, tail) = path.rsplit_once('/')?;
        let alias = percent_encoding::percent_decode_str(tail)
            .decode_utf8()
            .ok()?
            .into_owned();
        if alias.trim().is_empty()
            || alias.contains(['/', '\\'])
            || alias.contains(char::is_control)
        {
            return None;
        }
        let endpoint = match url.scheme() {
            "tcp" if base.is_empty() => Self::Tcp(
                host.trim_matches(['[', ']']).to_owned(),
                url.port().unwrap_or(1542),
            ),
            "http" if base.to_ascii_lowercase().ends_with(".1ccr") => {
                url.path_segments_mut().ok()?.pop();
                let client = Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .no_proxy()
                    .build()
                    .ok()?;
                Self::Http(url, client)
            }
            _ => return None,
        };
        Some((endpoint, alias))
    }

    pub async fn send(&self, body: String) -> Result<Vec<u8>, Failure> {
        match self {
            Self::Tcp(host, port) => tcp(host, *port, &body).await,
            Self::Http(url, client) => {
                let mut response = client
                    .post(url.clone())
                    .header("Content-Type", "application/xml")
                    .body(body)
                    .send()
                    .await
                    .map_err(|_| Failure::Connection)?;
                check_status(response.status().as_u16())?;
                let mut data = Vec::new();
                while let Some(bytes) = response.chunk().await.map_err(|_| Failure::Invalid)? {
                    if bytes.len() > LIMIT - data.len() {
                        return Err(Failure::Invalid);
                    }
                    data.extend_from_slice(&bytes);
                }
                Ok(data)
            }
        }
    }
}

fn check_status(code: u16) -> Result<(), Failure> {
    match code {
        200 => Ok(()),
        401 => Err(Failure::Authentication),
        403 => Err(Failure::Forbidden),
        502..=504 => Err(Failure::Connection),
        _ => Err(Failure::Rejected),
    }
}

async fn tcp(host: &str, port: u16, body: &str) -> Result<Vec<u8>, Failure> {
    let mut stream = TcpStream::connect((host, port))
        .await
        .map_err(|_| Failure::Connection)?;
    let mut greeting = [0; 5];
    stream
        .read_exact(&mut greeting)
        .await
        .map_err(|_| Failure::Connection)?;
    if greeting != [0x53, 0xf5, 0xc6, 0x1a, 0x7b] {
        return Err(Failure::Invalid);
    }
    let head = format!(
        "POST / HTTP/1.1\r\nContent-Type: application/xml\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    for part in [head.as_bytes(), body.as_bytes(), &END] {
        stream
            .write_all(part)
            .await
            .map_err(|_| Failure::Connection)?;
    }
    let mut stream = BufReader::new(stream);
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        let left = HEADER_LIMIT - header.len();
        if (&mut stream)
            .take(left as u64)
            .read_until(b'\n', &mut header)
            .await
            .map_err(|_| Failure::Invalid)?
            == 0
        {
            return Err(Failure::Invalid);
        }
    }
    let mut fields = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut fields);
    if !response
        .parse(&header)
        .map_err(|_| Failure::Invalid)?
        .is_complete()
    {
        return Err(Failure::Invalid);
    }
    check_status(response.code.ok_or(Failure::Invalid)?)?;
    let mut lengths = response
        .headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("content-length"));
    let size = lengths
        .next()
        .and_then(|h| std::str::from_utf8(h.value).ok()?.parse::<usize>().ok())
        .ok_or(Failure::Invalid)?;
    if size > LIMIT
        || lengths.next().is_some()
        || response
            .headers
            .iter()
            .any(|h| h.name.eq_ignore_ascii_case("transfer-encoding"))
    {
        return Err(Failure::Invalid);
    }
    let mut data = vec![0; size];
    let mut end = [0; 4];
    stream
        .read_exact(&mut data)
        .await
        .map_err(|_| Failure::Invalid)?;
    stream
        .read_exact(&mut end)
        .await
        .map_err(|_| Failure::Invalid)?;
    if end != END {
        return Err(Failure::Invalid);
    }
    Ok(data)
}
