use super::{AVATAR_HOSTS, THUMBNAIL_HOSTS, UrlError, normalize_host};

#[test]
fn avatar_hosts_are_a_subset_of_thumbnail_hosts() {
    for host in AVATAR_HOSTS.hosts() {
        assert!(THUMBNAIL_HOSTS.allows_host(host), "{host}");
    }
}

#[test]
fn avatar_hosts_reject_thumbnail_only_hosts() {
    for host in ["i.ytimg.com", "lh3.googleusercontent.com", "i9.ytimg.com"] {
        assert!(!AVATAR_HOSTS.allows_host(host), "{host}");
    }
}

#[test]
fn validate_url_matches_go_table() {
    for raw in [
        "https://yt3.ggpht.com/avatar=s88-c",
        "https://yt3.googleusercontent.com/img=s288",
        "https://YT3.ggpht.com./x",
        "https://yt3.ggpht.com:443/x",
    ] {
        assert!(AVATAR_HOSTS.validate_url(raw).is_ok(), "{raw}");
    }
    for raw in [
        "http://yt3.ggpht.com/x",
        "https://yt3.ggpht.com:8080/x",
        "https://evil.com@yt3.ggpht.com/x",
        "https://@yt3.ggpht.com/x",
        "https://127.0.0.1/x.jpg",
        "https://[::1]/x.jpg",
        "https://i.ytimg.com/vi/a/hq.jpg",
        "https://notytimg.com/x.jpg",
        "file:///etc/passwd",
        "https:///x.jpg",
        "not a url",
    ] {
        assert!(AVATAR_HOSTS.validate_url(raw).is_err(), "{raw}");
    }
    assert!(THUMBNAIL_HOSTS.allows_url("https://i9.ytimg.com/vi/abc/hqdefault.jpg"));
    assert!(!THUMBNAIL_HOSTS.allows_url("https://notytimg.com/x.jpg"));
}

#[test]
fn validate_url_reports_the_rejected_part() {
    assert_eq!(
        AVATAR_HOSTS.validate_url("https://yt3.ggpht.com:8080/x"),
        Err(UrlError::Port(8080))
    );
    assert_eq!(
        AVATAR_HOSTS.validate_url("https://127.0.0.1/x"),
        Err(UrlError::IpLiteral("127.0.0.1".to_owned()))
    );
    assert_eq!(
        AVATAR_HOSTS.validate_url("https://u:p@yt3.ggpht.com/x"),
        Err(UrlError::Userinfo)
    );
    assert_eq!(normalize_host(" Yt3.GGPHT.com. "), "yt3.ggpht.com");
}
