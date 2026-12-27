use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
    pub delay: Duration,
}

impl Reply {
    pub fn json(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: vec![("content-type", "application/json".to_owned())],
            body: body.into(),
            delay: Duration::ZERO,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Seen {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

pub struct Server {
    pub url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Server {
    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().expect("seen").clone()
    }
}

async fn record(request: Request<Incoming>) -> Seen {
    let method = request.method().to_string();
    let path = request.uri().path().to_owned();
    let headers: Vec<(String, String)> = request
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.to_string(),
                value.to_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let body = request
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes()
        .to_vec();
    Seen {
        method,
        path,
        headers,
        body,
    }
}

fn respond(reply: &Reply) -> Response<Full<Bytes>> {
    let mut response = Response::builder().status(reply.status);
    for (name, value) in &reply.headers {
        response = response.header(*name, value);
    }
    response
        .body(Full::new(Bytes::from(reply.body.clone())))
        .expect("response")
}

type Replies = Arc<Vec<Reply>>;
type Log = Arc<Mutex<Vec<Seen>>>;

async fn handle(
    seen: Log,
    replies: Replies,
    request: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let recorded = record(request).await;
    let index = {
        let mut seen = seen.lock().expect("seen");
        seen.push(recorded);
        seen.len() - 1
    };
    let reply = &replies[index.min(replies.len() - 1)];
    tokio::time::sleep(reply.delay).await;
    Ok(respond(reply))
}

async fn accept(listener: TcpListener, seen: Log, replies: Replies) {
    while let Ok((stream, _)) = listener.accept().await {
        let (seen, replies) = (Arc::clone(&seen), Arc::clone(&replies));
        let service =
            service_fn(move |request| handle(Arc::clone(&seen), Arc::clone(&replies), request));
        tokio::spawn(
            hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service),
        );
    }
}

pub async fn serve(replies: Vec<Reply>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr: SocketAddr = listener.local_addr().expect("addr");
    let seen = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn(accept(listener, Arc::clone(&seen), Arc::new(replies)));
    Server {
        url: format!("http://{addr}"),
        seen,
    }
}
