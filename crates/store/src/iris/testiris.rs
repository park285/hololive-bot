use std::io;
use std::net::SocketAddr;

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use iris_client::Client;
use tokio::net::TcpListener;

const EPOCH: &str = "000102030405060708090a0b0c0d0e0f";
#[cfg(feature = "sender")]
pub const ACCEPTED: &str =
    r#"{"success":true,"delivery":"queued","requestId":"reply-123","room":"room-a","type":"text"}"#;

#[derive(Clone, Copy, Debug)]
pub enum Script {
    Json(u16, &'static str),
    Abort,
}

fn json(status: u16, body: impl Into<Bytes>) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(body.into()))
        .expect("scripted response")
}

fn respond(
    request: &Request<Incoming>,
    script: Script,
) -> Result<Response<Full<Bytes>>, io::Error> {
    if request.uri().path().ends_with("/auth/epoch") {
        return Ok(json(200, format!(r#"{{"epoch":"{EPOCH}"}}"#)));
    }
    match script {
        Script::Json(status, body) => Ok(json(status, body)),
        Script::Abort => Err(io::Error::other("scripted abort")),
    }
}

fn client(address: SocketAddr) -> Client {
    Client::builder()
        .base_url(format!("http://{address}"))
        .bot_token("test-token")
        .unrestricted_http1_for_tests()
        .build()
        .expect("iris client")
}

pub async fn serve(script: Script) -> Client {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind scripted iris");
    let address = listener.local_addr().expect("scripted iris address");
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let service = service_fn(move |request| std::future::ready(respond(&request, script)));
            tokio::spawn(
                hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service),
            );
        }
    });
    client(address)
}

#[cfg(feature = "sender")]
pub async fn unreachable() -> Client {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind probe");
    let address = listener.local_addr().expect("probe address");
    drop(listener);
    client(address)
}
