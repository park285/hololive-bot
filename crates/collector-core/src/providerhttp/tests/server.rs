use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

#[derive(Clone)]
pub enum Reply {
    Raw(Vec<u8>),
    Delayed(Duration, Vec<u8>),
    Truncated(Vec<u8>),
    Hang,
}

pub struct Server {
    pub base: String,
    pub connections: Arc<AtomicUsize>,
    pub active: Arc<AtomicUsize>,
    pub peak: Arc<AtomicUsize>,
}

pub fn response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Reply {
    let mut raw = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\n", body.len());
    for (name, value) in headers {
        raw.push_str(name);
        raw.push_str(": ");
        raw.push_str(value);
        raw.push_str("\r\n");
    }
    raw.push_str("\r\n");
    let mut bytes = raw.into_bytes();
    bytes.extend_from_slice(body);
    Reply::Raw(bytes)
}

pub fn json(body: &str) -> Reply {
    response(
        "200 OK",
        &[("content-type", "application/json")],
        body.as_bytes(),
    )
}

async fn read_request(stream: &mut TcpStream) -> bool {
    let mut seen = Vec::new();
    let mut buffer = [0u8; 1024];
    while !seen.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => return false,
            Ok(count) => seen.extend_from_slice(&buffer[..count]),
        }
    }
    true
}

async fn answer(stream: &mut TcpStream, reply: Option<Reply>) -> bool {
    match reply {
        Some(Reply::Raw(bytes)) => stream.write_all(&bytes).await.is_ok(),
        Some(Reply::Delayed(delay, bytes)) => {
            tokio::time::sleep(delay).await;
            stream.write_all(&bytes).await.is_ok()
        }
        Some(Reply::Truncated(bytes)) => {
            drop(stream.write_all(&bytes).await);
            false
        }
        Some(Reply::Hang) => {
            tokio::time::sleep(Duration::from_secs(30)).await;
            false
        }
        None => false,
    }
}

struct Shared {
    replies: Mutex<Vec<Reply>>,
    active: Arc<AtomicUsize>,
    peak: Arc<AtomicUsize>,
}

async fn handle(mut stream: TcpStream, shared: Arc<Shared>) {
    let active = shared.active.fetch_add(1, Ordering::SeqCst) + 1;
    shared.peak.fetch_max(active, Ordering::SeqCst);
    while read_request(&mut stream).await {
        let reply = shared.replies.lock().await.pop();
        if !answer(&mut stream, reply).await {
            break;
        }
    }
    shared.active.fetch_sub(1, Ordering::SeqCst);
}

pub async fn serve(mut replies: Vec<Reply>) -> Server {
    replies.reverse();
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let connections = Arc::new(AtomicUsize::new(0));
    let shared = Arc::new(Shared {
        replies: Mutex::new(replies),
        active: Arc::new(AtomicUsize::new(0)),
        peak: Arc::new(AtomicUsize::new(0)),
    });
    let server = Server {
        base: format!("http://{address}"),
        connections: Arc::clone(&connections),
        active: Arc::clone(&shared.active),
        peak: Arc::clone(&shared.peak),
    };
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            connections.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(handle(stream, Arc::clone(&shared)));
        }
    });
    server
}
