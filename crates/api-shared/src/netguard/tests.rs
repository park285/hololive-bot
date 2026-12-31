use std::assert_matches;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV6};
use std::time::Duration;

use super::{Error, Policy, Prefix, Resolver, is_blocked, literal, normalize_host};

const BLOCKED_CASES: [(&str, bool); 28] = [
    ("0.0.0.0", true),
    ("127.0.0.1", true),
    ("10.0.0.1", true),
    ("100.64.0.1", true),
    ("169.254.169.254", true),
    ("::ffff:169.254.169.254", true),
    ("192.0.2.1", true),
    ("::ffff:192.0.2.1", true),
    ("198.18.0.1", true),
    ("240.0.0.1", true),
    ("255.255.255.255", true),
    ("224.0.0.1", true),
    ("::1", true),
    ("64:ff9b::a9fe:a9fe", true),
    ("64:ff9b:1::1", true),
    ("100::1", true),
    ("100:0:0:1::1", true),
    ("2001:2::1", true),
    ("2001:db8::1", true),
    ("3fff::1", true),
    ("5f00::1", true),
    ("fe80::1", true),
    ("ff02::1", true),
    ("fc00::1", true),
    ("8.8.8.8", false),
    ("93.184.216.34", false),
    ("2001:4860:4860::8888", false),
    ("::ffff:8.8.8.8", false),
];

const ZONED: [&str; 8] = [
    "fc00::1",
    "64:ff9b::a9fe:a9fe",
    "fe80::1",
    "::1",
    "ff02::1",
    "2001:db8::1",
    "::ffff:169.254.169.254",
    "2001:4860:4860::8888",
];

fn ip(text: &str) -> IpAddr {
    text.parse().expect("ip")
}

type Answer<'a> = (&'a str, &'a [&'a str]);

fn answers(entries: &[Answer<'_>]) -> Resolver {
    Resolver::Static(
        entries
            .iter()
            .map(|(host, ips)| {
                (
                    (*host).to_owned(),
                    ips.iter().map(|text| ip(text)).collect(),
                )
            })
            .collect::<HashMap<_, _>>(),
    )
}

#[test]
fn blocked_addresses_match_go() {
    for (text, want) in BLOCKED_CASES {
        assert_eq!(is_blocked(ip(text)), want, "{text}");
    }
}

#[test]
fn zoned_addresses_fail_closed() {
    let policy = Policy::default();
    for text in ZONED {
        let IpAddr::V6(v6) = ip(text) else {
            panic!("{text} is not ipv6");
        };
        let zoned = SocketAddr::V6(SocketAddrV6::new(v6, 443, 0, 2));
        assert!(!policy.allows_addr(zoned), "{text}");
    }
}

#[tokio::test]
async fn targets_are_checked_for_scheme_host_port_and_userinfo() {
    let policy = Policy {
        hosts: vec!["example.com".to_owned()],
        ports: vec![443],
        resolver: answers(&[("example.com", &["93.184.216.34"])]),
        lookup_timeout: Some(Duration::from_secs(1)),
        ..Policy::default()
    };
    assert_eq!(
        validated(&policy, "https://example.com/path")
            .await
            .expect("validated"),
        [ip("93.184.216.34")]
    );
    let rejected = [
        "https://other.example/path",
        "https://example.com:444/path",
        "file://example.com/path",
        "https://user:pass@example.com/path",
        "not a url",
    ];
    let got: Vec<String> = rejected
        .iter()
        .map(|raw| policy.check_str(raw).expect_err(raw).to_string())
        .collect();
    assert_eq!(
        got,
        [
            "netguard: host not allowed: other.example",
            "netguard: port Some(444) is not allowed",
            "netguard: unsupported URL scheme: file",
            "netguard: URL must not carry userinfo",
            "netguard: parse URL: relative URL without a base",
        ]
    );
}

async fn validated(policy: &Policy, raw: &str) -> Result<Vec<IpAddr>, Error> {
    let url = reqwest::Url::parse(raw).expect("url");
    policy.check(&url)?;
    let host = url.host_str().expect("host");
    if let Some(ip) = literal(host) {
        return Ok(vec![ip]);
    }
    let resolved = policy.resolve(&normalize_host(host)).await?;
    Ok(resolved.iter().map(SocketAddr::ip).collect())
}

#[tokio::test]
async fn any_blocked_dns_answer_rejects_the_target() {
    let policy = Policy {
        resolver: answers(&[
            ("internal.test", &["127.0.0.1"]),
            ("mixed.test", &["8.8.8.8", "100.64.0.1"]),
            ("overlay.test", &["100.64.0.1"]),
        ]),
        ..Policy::default()
    };
    for raw in [
        "https://internal.test/secret",
        "https://mixed.test/resource",
    ] {
        assert_matches!(
            validated(&policy, raw).await,
            Err(Error::Blocked { .. }),
            "{raw}"
        );
    }
    assert_matches!(
        validated(&policy, "https://overlay.test/r").await,
        Err(Error::Blocked { .. })
    );
    let overlay = Policy {
        allowed_prefixes: vec![Prefix::v4(Ipv4Addr::new(100, 64, 0, 0), 10)],
        ..policy
    };
    assert_eq!(
        validated(&overlay, "https://overlay.test/r")
            .await
            .expect("allowed"),
        [ip("100.64.0.1")]
    );
    assert_matches!(
        validated(&overlay, "https://missing.test/r").await,
        Err(Error::NoAddresses(_)),
    );
}

#[tokio::test]
async fn idn_hosts_match_the_allowlist_in_either_form() {
    for allowed in ["bücher.example", "xn--bcher-kva.example"] {
        let policy = Policy {
            hosts: vec![allowed.to_owned()],
            resolver: answers(&[("xn--bcher-kva.example", &["93.184.216.34"])]),
            ..Policy::default()
        };
        for raw in [
            "https://bücher.example/path",
            "https://xn--bcher-kva.example/path",
        ] {
            assert!(validated(&policy, raw).await.is_ok(), "{allowed} {raw}");
        }
    }
    let other = Policy {
        hosts: vec!["allowed.example".to_owned()],
        ..Policy::default()
    };
    assert_matches!(
        other.check_str("https://bücher.example/path"),
        Err(Error::Host(host)) if host == "xn--bcher-kva.example",
    );
}

#[test]
fn host_suffixes_allow_matching_subdomains_only() {
    let policy = Policy {
        host_suffixes: vec![".ytimg.com".to_owned()],
        ..Policy::default()
    };
    assert!(
        policy
            .check_str("https://i9.ytimg.com/vi/abc/default.jpg")
            .is_ok()
    );
    assert_matches!(
        policy.check_str("https://ytimg.com/vi/abc/default.jpg"),
        Err(Error::Host(host)) if host == "ytimg.com",
    );
    assert_matches!(
        policy.check_str("https://evil-ytimg.com/vi/abc/default.jpg"),
        Err(Error::Host(host)) if host == "evil-ytimg.com",
    );
}

#[test]
fn a_suffix_without_a_leading_dot_still_requires_a_label_boundary() {
    let policy = Policy {
        host_suffixes: vec!["ytimg.com".to_owned()],
        ..Policy::default()
    };
    assert!(
        policy
            .check_str("https://i9.ytimg.com/vi/abc/default.jpg")
            .is_ok()
    );
    assert_matches!(
        policy.check_str("https://evil-ytimg.com/vi/abc/default.jpg"),
        Err(Error::Host(host)) if host == "evil-ytimg.com",
    );
}

#[test]
fn ipv4_translated_ipv6_addresses_are_blocked() {
    for text in ["::ffff:0:7f00:1", "::ffff:0:a00:1", "::ffff:0:808:808"] {
        assert!(is_blocked(ip(text)), "{text}");
    }
}

mod client;
