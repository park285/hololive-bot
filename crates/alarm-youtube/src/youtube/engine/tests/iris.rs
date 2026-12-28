use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use iris_client::Client;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const EPOCH: &str = r#"{"epoch":"000102030405060708090a0b0c0d0e0f"}"#;

#[derive(Clone, Copy, Debug)]
pub enum Reply {
    Accept,
    Json(u16, &'static str),
    Stall(Duration),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    pub kind: String,
    pub room: String,
    pub data: String,
    pub client_request_id: String,
}

#[derive(Default)]
struct State {
    script: VecDeque<Reply>,
    sent: Vec<Sent>,
    accepted: usize,
}

#[derive(Clone)]
pub struct FakeIris {
    address: SocketAddr,
    state: Arc<Mutex<State>>,
}

struct Request {
    path: String,
    body: Vec<u8>,
}

fn field(body: &Value, name: &str) -> String {
    body.get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

async fn content_length(reader: &mut BufReader<TcpStream>) -> Option<usize> {
    let mut length = 0;
    let mut line = String::new();
    loop {
        line.clear();
        reader.read_line(&mut line).await.ok()?;
        let header = line.trim_end();
        if header.is_empty() {
            return Some(length);
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok()?;
        }
    }
}

async fn read_request(reader: &mut BufReader<TcpStream>) -> Option<Request> {
    let mut line = String::new();
    if reader.read_line(&mut line).await.ok()? == 0 {
        return None;
    }
    let path = line.split_whitespace().nth(1)?.to_owned();
    let mut body = vec![0; content_length(reader).await?];
    reader.read_exact(&mut body).await.ok()?;
    Some(Request { path, body })
}

impl FakeIris {
    pub async fn start() -> Self {
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .expect("bind fake iris");
        let iris = Self {
            address: listener.local_addr().expect("fake iris address"),
            state: Arc::default(),
        };
        let serving = iris.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serving.clone().serve(stream));
            }
        });
        iris
    }

    pub fn client(&self) -> Client {
        Client::builder()
            .base_url(format!("http://{}", self.address))
            .bot_token("test-token")
            .unrestricted_http1_for_tests()
            .build()
            .expect("fake iris client")
    }

    pub fn kakao(&self) -> hololive_store::kakaosender::Sender {
        let token = kakaotalk_bot::BotToken::new("test-token").expect("fixture");
        let client = kakaotalk_bot::Client::new(token)
            .expect("fake kakao client")
            .with_base_url(format!("http://{}", self.address));
        hololive_store::kakaosender::Sender::from_client(client)
    }

    pub fn script(&self, replies: impl IntoIterator<Item = Reply>) {
        self.lock().script.extend(replies);
    }

    pub fn sent(&self) -> Vec<Sent> {
        self.lock().sent.clone()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn reply(&self, request: &Request) -> (Reply, String) {
        if request.path.ends_with("/auth/epoch") {
            return (Reply::Json(200, EPOCH), String::new());
        }
        let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
        let mut state = self.lock();
        state.sent.push(Sent {
            kind: field(&body, "type"),
            room: field(&body, "room"),
            data: field(&body, "data"),
            client_request_id: field(&body, "clientRequestId"),
        });
        let reply = state.script.pop_front().unwrap_or(Reply::Accept);
        if matches!(reply, Reply::Accept) {
            state.accepted += 1;
        }
        let accepted = serde_json::json!({
            "success": true, "delivery": "queued",
            "requestId": format!("reply-{}", state.accepted),
            "room": body["room"], "type": body["type"],
        })
        .to_string();
        (reply, accepted)
    }

    async fn serve(self, stream: TcpStream) {
        let mut reader = BufReader::new(stream);
        while let Some(request) = read_request(&mut reader).await {
            let (status, body) = match self.reply(&request) {
                (Reply::Accept, accepted) => (202, accepted),
                (Reply::Json(status, body), _) => (status, body.to_owned()),
                (Reply::Stall(pause), _) => {
                    tokio::time::sleep(pause).await;
                    return;
                }
            };
            let response = format!(
                "HTTP/1.1 {status} Scripted\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            if reader
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .is_err()
            {
                return;
            }
        }
    }
}
