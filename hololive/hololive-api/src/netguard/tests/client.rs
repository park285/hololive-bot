use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::super::{Client, Error, Options, Policy, Prefix, Redirects, Resolver};

struct Fixture {
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Fixture {
    fn seen(&self) -> Vec<String> {
        self.seen.lock().expect("seen").clone()
    }

    fn url(&self, host: &str, path: &str) -> String {
        format!("http://{host}:{}{path}", self.port)
    }
}

fn route(path: &str, port: u16) -> String {
    let location = match path.split('/').collect::<Vec<_>>().as_slice() {
        ["", "hop", "0"] => None,
        ["", "hop", count] => {
            let next = count.parse::<u32>().expect("count") - 1;
            Some(format!("http://photo.test:{port}/hop/{next}"))
        }
        ["", "to", target] => Some(format!("http://{target}:{port}/hop/0")),
        _ => None,
    };
    location.map_or_else(
        || "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_owned(),
        |location| {
            format!("HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        },
    )
}

async fn answer(mut stream: tokio::net::TcpStream, port: u16, seen: &Mutex<Vec<String>>) {
    let mut head = Vec::new();
    let mut buf = [0_u8; 1024];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(read) => head.extend_from_slice(&buf[..read]),
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
    seen.lock().expect("seen").push(head);
    let _ = stream.write_all(route(&path, port).as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn fixture() -> Fixture {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let shared = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            answer(stream, port, &shared).await;
        }
    });
    Fixture { port, seen }
}

fn seam(port: u16, loopback: &[IpAddr]) -> Policy {
    let hosts = ["photo.test", "cross.test", "other.test", "inner.test"];
    let mut answers: HashMap<String, Vec<IpAddr>> = hosts
        .iter()
        .map(|host| ((*host).to_owned(), vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]))
        .collect();
    answers.insert("inner.test".to_owned(), loopback.to_vec());
    Policy {
        hosts: vec![
            "photo.test".to_owned(),
            "cross.test".to_owned(),
            "inner.test".to_owned(),
        ],
        schemes: vec!["http".to_owned()],
        ports: vec![port],
        allowed_prefixes: vec![Prefix::v4(Ipv4Addr::LOCALHOST, 32)],
        resolver: Resolver::Static(answers),
        lookup_timeout: None,
    }
}

fn client(policy: Policy, redirects: Redirects) -> Client {
    Client::new(Options {
        policy,
        redirects,
        timeout: Duration::from_secs(5),
        connect_timeout: Duration::from_secs(5),
    })
    .expect("client")
}

fn guard_error(error: &reqwest::Error) -> Option<&Error> {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = cause {
        if let Some(found) = current.downcast_ref::<Error>() {
            return Some(found);
        }
        cause = current.source();
    }
    None
}

async fn fetch(client: &Client, url: &str) -> Result<u16, String> {
    let response = client.get(url).map_err(|e| e.to_string())?.send().await;
    match response {
        Ok(response) => Ok(response.status().as_u16()),
        Err(error) => {
            Err(guard_error(&error).map_or_else(|| error.to_string(), ToString::to_string))
        }
    }
}

#[tokio::test]
async fn a_test_resolver_maps_an_allowlisted_host_to_a_local_fixture() {
    let fx = fixture().await;
    let guarded = client(seam(fx.port, &[]), Redirects::Follow(2));
    assert_eq!(
        fetch(&guarded, &fx.url("photo.test", "/hop/0")).await,
        Ok(200)
    );
    assert_eq!(fx.seen().len(), 1);
    let public_only = Policy {
        allowed_prefixes: Vec::new(),
        ..seam(fx.port, &[])
    };
    let blocked = fetch(
        &client(public_only, Redirects::Follow(2)),
        &fx.url("photo.test", "/hop/0"),
    )
    .await;
    assert_eq!(
        blocked,
        Err(
            "netguard: target resolves to a blocked IP address: photo.test -> 127.0.0.1".to_owned()
        )
    );
    assert_eq!(fx.seen().len(), 1);
}

#[tokio::test]
async fn disallowed_targets_fail_before_any_connection() {
    let fx = fixture().await;
    let mixed = [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
    ];
    let guarded = client(seam(fx.port, &mixed), Redirects::Follow(2));
    let cases = [
        (
            fx.url("other.test", "/hop/0"),
            "netguard: host not allowed: other.test",
        ),
        (
            format!("https://photo.test:{}/hop/0", fx.port),
            "netguard: unsupported URL scheme: https",
        ),
        (
            "http://photo.test:1/hop/0".to_owned(),
            "netguard: port Some(1) is not allowed",
        ),
        (
            fx.url("10.0.0.1", "/"),
            "netguard: host not allowed: 10.0.0.1",
        ),
        (
            fx.url("inner.test", "/hop/0"),
            "netguard: target resolves to a blocked IP address: inner.test -> 10.0.0.1",
        ),
    ];
    for (url, want) in cases {
        assert_eq!(fetch(&guarded, &url).await, Err(want.to_owned()), "{url}");
    }
    assert_eq!(fx.seen(), [] as [String; 0]);
}

#[tokio::test]
async fn redirects_are_limited_and_every_hop_is_rechecked() {
    let fx = fixture().await;
    let two = client(seam(fx.port, &[]), Redirects::Follow(2));
    assert_eq!(fetch(&two, &fx.url("photo.test", "/hop/2")).await, Ok(200));
    assert_eq!(
        fetch(&two, &fx.url("photo.test", "/hop/3")).await,
        Err("netguard: too many redirects".to_owned())
    );
    let cases = [
        ("/to/other.test", "netguard: host not allowed: other.test"),
        (
            "/to/user@photo.test",
            "netguard: URL must not carry userinfo",
        ),
    ];
    for (path, want) in cases {
        assert_eq!(
            fetch(&two, &fx.url("photo.test", path)).await,
            Err(want.to_owned()),
            "{path}"
        );
    }
    let default_limit = client(seam(fx.port, &[]), Redirects::Follow(0));
    assert_eq!(
        fetch(&default_limit, &fx.url("photo.test", "/hop/10")).await,
        Ok(200)
    );
    assert!(
        fetch(&default_limit, &fx.url("photo.test", "/hop/11"))
            .await
            .is_err()
    );
    let stop = client(seam(fx.port, &[]), Redirects::Stop);
    assert_eq!(fetch(&stop, &fx.url("photo.test", "/hop/1")).await, Ok(302));
}

#[tokio::test]
async fn cross_origin_redirects_drop_credentials() {
    let fx = fixture().await;
    let guarded = client(seam(fx.port, &[]), Redirects::Follow(2));
    let status = guarded
        .get(&fx.url("photo.test", "/to/cross.test"))
        .expect("allowed")
        .header("authorization", "Bearer secret")
        .send()
        .await
        .expect("sent")
        .status();
    assert_eq!(status.as_u16(), 200);
    let seen = fx.seen();
    assert_eq!(seen.len(), 2);
    assert!(
        seen[0]
            .to_ascii_lowercase()
            .contains("authorization: bearer secret")
    );
    assert!(
        !seen[1].to_ascii_lowercase().contains("authorization"),
        "{}",
        seen[1]
    );
}
