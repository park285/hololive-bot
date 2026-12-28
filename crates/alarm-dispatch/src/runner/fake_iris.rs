use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use iris_client::Client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

const EPOCH: &str = r#"{"epoch":"000102030405060708090a0b0c0d0e0f"}"#;
const HEADER_END: &[u8] = b"\r\n\r\n";
pub const ACCEPTED: &str =
    r#"{"success":true,"delivery":"queued","requestId":"reply-123","room":"room-a","type":"text"}"#;
pub const OUTCOME_UNKNOWN: &str = r#"{"message":"x","code":"CLIENT_REQUEST_ID_OUTCOME_UNKNOWN"}"#;
pub const PRE_HANDOFF: &str = r#"{"message":"x","code":"CLIENT_REQUEST_ID_FAILED"}"#;
pub const BUSY: &str = r#"{"message":"busy"}"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Json(u16, &'static str),
    RetryAfter(u16, u64, &'static str),
    Abort,
    Hang,
}

#[derive(Debug, Default)]
struct Script {
    replies: VecDeque<Reply>,
    last: Option<Reply>,
    requests: Vec<String>,
    pause: Option<Pause>,
}

#[derive(Debug)]
struct Pause {
    received: oneshot::Sender<()>,
    resume: oneshot::Receiver<()>,
}

impl Script {
    fn next(&mut self, body: String) -> Reply {
        self.requests.push(body);
        if let Some(reply) = self.replies.pop_front() {
            self.last = Some(reply);
        }
        self.last.unwrap_or(Reply::Json(202, ACCEPTED))
    }
}

#[derive(Clone, Debug)]
pub struct FakeIris {
    script: Arc<Mutex<Script>>,
    address: SocketAddr,
}

impl FakeIris {
    pub async fn start(replies: impl IntoIterator<Item = Reply>) -> Self {
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .expect("bind fake iris");
        let address = listener.local_addr().expect("fake iris address");
        let script = Arc::new(Mutex::new(Script {
            replies: replies.into_iter().collect(),
            ..Script::default()
        }));
        let shared = Arc::clone(&script);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(connection(stream, Arc::clone(&shared)));
            }
        });
        Self { script, address }
    }

    pub fn client(&self) -> Client {
        Client::builder()
            .base_url(format!("http://{}", self.address))
            .bot_token("test-token")
            .unrestricted_http1_for_tests()
            .build()
            .expect("iris client")
    }

    pub fn kakao(&self) -> hololive_store::kakaosender::Sender {
        let token = kakaotalk_bot::BotToken::new("test-token").expect("fixture");
        let client = kakaotalk_bot::Client::new(token)
            .expect("fake kakao client")
            .with_base_url(format!("http://{}", self.address));
        hololive_store::kakaosender::Sender::from_client(client)
    }

    pub fn requests(&self) -> Vec<String> {
        lock(&self.script).requests.clone()
    }

    pub fn pause_next(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (received, wait) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        let prior = lock(&self.script).pause.replace(Pause { received, resume });
        assert!(prior.is_none());
        (wait, release)
    }
}

fn lock(script: &Mutex<Script>) -> MutexGuard<'_, Script> {
    script.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn next_reply(script: &Mutex<Script>, path: &str, body: String) -> Reply {
    if path.ends_with("/auth/epoch") {
        return Reply::Json(200, EPOCH);
    }
    let (reply, pause) = {
        let mut state = lock(script);
        (state.next(body), state.pause.take())
    };
    if let Some(pause) = pause {
        let _ = pause.received.send(());
        let _ = pause.resume.await;
    }
    reply
}

async fn connection(mut stream: TcpStream, script: Arc<Mutex<Script>>) {
    while let Some((path, body)) = read_request(&mut stream).await {
        let reply = next_reply(&script, &path, body).await;
        let written = match reply {
            Reply::Json(status, body) => respond(&mut stream, status, "", body).await,
            Reply::RetryAfter(status, seconds, body) => {
                let header = format!("retry-after: {seconds}\r\n");
                respond(&mut stream, status, &header, body).await
            }
            Reply::Abort => return,
            Reply::Hang => std::future::pending().await,
        };
        if written.is_err() {
            return;
        }
    }
}

async fn read_request(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut buffer = Vec::new();
    let header_end = loop {
        if let Some(at) = buffer
            .windows(HEADER_END.len())
            .position(|w| w == HEADER_END)
        {
            break at + HEADER_END.len();
        }
        read_more(stream, &mut buffer).await?;
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let path = head.split_whitespace().nth(1)?.to_owned();
    let length = content_length(&head);
    while buffer.len() < header_end + length {
        read_more(stream, &mut buffer).await?;
    }
    let body = String::from_utf8_lossy(&buffer[header_end..header_end + length]).into_owned();
    Some((path, body))
}

async fn read_more(stream: &mut TcpStream, buffer: &mut Vec<u8>) -> Option<()> {
    let mut chunk = [0_u8; 4096];
    let read = stream
        .read(&mut chunk)
        .await
        .ok()
        .filter(|read| *read > 0)?;
    buffer.extend_from_slice(&chunk[..read]);
    Some(())
}

fn content_length(head: &str) -> usize {
    head.lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse().ok())
        .unwrap_or_default()
}

async fn respond(
    stream: &mut TcpStream,
    status: u16,
    headers: &str,
    body: &str,
) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status} Scripted\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{headers}\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await
}
