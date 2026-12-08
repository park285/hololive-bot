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

#[tokio::test]
async fn a_private_bind_directory_left_by_a_crash_is_reused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let socket = dir.path().join("worker.sock");
    let leftover = dir.path().join(format!(".bind-{}", std::process::id()));
    std::fs::create_dir(&leftover).expect("leftover directory");
    StdUnixListener::bind(leftover.join("s")).expect("leftover socket");
    let listener = bind(&socket.to_string_lossy())
        .await
        .expect("leftover bind directory is replaced");
    assert!(!leftover.exists());
    assert!(socket.exists());
    drop(listener);
}

#[tokio::test]
async fn a_socket_path_near_the_unix_limit_binds() {
    const TARGET_LEN: usize = 100;
    let dir = tempfile::tempdir_in("/tmp").expect("tempdir");
    let base = dir.path().as_os_str().len();
    let padding = TARGET_LEN - base - "/".len() - "/worker.sock".len();
    let nested = dir.path().join("p".repeat(padding));
    std::fs::create_dir(&nested).expect("nested directory");
    let socket = nested.join("worker.sock");
    assert_eq!(socket.as_os_str().len(), TARGET_LEN);
    let listener = bind(&socket.to_string_lossy())
        .await
        .expect("a socket path the kernel accepts binds");
    assert!(socket.exists());
    drop(listener);
}
