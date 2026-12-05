use std::fmt::Write as _;
use std::io;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

pub const FAKE_NODE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/fake-node");

pub fn fake_node(name: &str) -> String {
    format!("{FAKE_NODE_DIR}/{name}.sh")
}

#[derive(Debug)]
pub struct Exchange {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Exchange {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("response body is JSON")
    }
}

pub struct Outgoing<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub content_type: Option<&'a str>,
    pub body: Option<&'a [u8]>,
}

pub struct Client<S> {
    stream: BufReader<S>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Client<S> {
    pub fn new(stream: S) -> Self {
        Self {
            stream: BufReader::new(stream),
        }
    }

    pub async fn send(&mut self, outgoing: Outgoing<'_>) -> io::Result<Exchange> {
        let Outgoing {
            method,
            path,
            content_type,
            body,
        } = outgoing;
        let mut request = format!("{method} {path} HTTP/1.1\r\nHost: po-broker\r\n");
        if let Some(content_type) = content_type {
            write!(request, "Content-Type: {content_type}\r\n").map_err(io::Error::other)?;
        }
        if let Some(body) = body {
            write!(request, "Content-Length: {}\r\n", body.len()).map_err(io::Error::other)?;
        }
        request.push_str("\r\n");
        let stream = self.stream.get_mut();
        stream.write_all(request.as_bytes()).await?;
        stream.write_all(body.unwrap_or_default()).await?;
        self.receive(method == "HEAD").await
    }

    pub async fn json(&mut self, method: &str, path: &str, body: &str) -> io::Result<Exchange> {
        let content_type = (!body.is_empty()).then_some("application/json");
        let body = (!body.is_empty()).then_some(body.as_bytes());
        self.send(Outgoing {
            method,
            path,
            content_type,
            body,
        })
        .await
    }

    pub async fn write_raw(&mut self, data: &[u8]) -> io::Result<()> {
        self.stream.get_mut().write_all(data).await
    }

    pub async fn receive(&mut self, head_only: bool) -> io::Result<Exchange> {
        let mut line = String::new();
        self.stream.read_line(&mut line).await?;
        let status = line
            .split(' ')
            .nth(1)
            .and_then(|status| status.parse().ok())
            .ok_or_else(|| io::Error::other(format!("malformed status line {line:?}")))?;
        let mut headers = Vec::new();
        loop {
            line.clear();
            self.stream.read_line(&mut line).await?;
            let Some((name, value)) = line.trim_end().split_once(':') else {
                break;
            };
            headers.push((name.to_owned(), value.trim().to_owned()));
        }
        let mut exchange = Exchange {
            status,
            headers,
            body: Vec::new(),
        };
        let length = exchange
            .header("content-length")
            .and_then(|length| length.parse().ok())
            .unwrap_or(0);
        exchange.body.resize(if head_only { 0 } else { length }, 0);
        self.stream.read_exact(&mut exchange.body).await?;
        Ok(exchange)
    }

    pub async fn closed(&mut self) -> bool {
        let mut byte = [0; 1];
        matches!(self.stream.read(&mut byte).await, Ok(0) | Err(_))
    }
}
