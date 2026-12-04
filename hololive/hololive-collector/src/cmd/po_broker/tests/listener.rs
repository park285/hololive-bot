use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener as StdUnixListener;

use super::super::listener::bind;

#[tokio::test]
async fn stale_socket_is_replaced_and_restricted_to_the_group() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("worker.sock");
    let stale = tokio::net::UnixSocket::new_stream().expect("socket opens");
    stale.bind(&socket).expect("stale socket binds");
    drop(stale);
    let listener = bind(&socket.to_string_lossy())
        .await
        .expect("stale socket is replaced");
    let mode = std::fs::metadata(&socket)
        .expect("socket exists")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o660);
    drop(listener);
}

#[tokio::test]
async fn active_socket_is_left_alone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("worker.sock");
    let active = StdUnixListener::bind(&socket).expect("active listener binds");
    let error = bind(&socket.to_string_lossy())
        .await
        .expect_err("active socket is refused");
    assert_eq!(error.to_string(), "socket already has a listener");
    drop(active);
}

#[tokio::test]
async fn regular_files_are_not_replaced() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("worker.sock");
    std::fs::write(&path, b"").expect("regular file");
    let error = bind(&path.to_string_lossy())
        .await
        .expect_err("regular file is refused");
    assert_eq!(error.to_string(), "socket path is not a socket");
    assert!(path.exists());
}
