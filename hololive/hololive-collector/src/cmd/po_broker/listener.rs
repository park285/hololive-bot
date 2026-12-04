use std::fs::{self, Permissions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::UnixListener as StdUnixListener;
use std::time::Duration;

use listenfd::ListenFd;
use tokio::net::{UnixListener, UnixStream};
use tokio::time::timeout;

const INHERITED_FD: i32 = 3;
const SOCKET_MODE: u32 = 0o660;
const PROBE_TIMEOUT: Duration = Duration::from_millis(200);

pub(super) fn take_inherited() -> io::Result<StdUnixListener> {
    let listener = ListenFd::from_env()
        .take_unix_listener(0)?
        .ok_or_else(|| io::Error::other("invalid inherited listener descriptor"))?;
    if listener.as_raw_fd() != INHERITED_FD {
        return Err(io::Error::other("invalid inherited listener descriptor"));
    }
    Ok(listener)
}

pub(super) fn inherited(listener: io::Result<StdUnixListener>) -> io::Result<UnixListener> {
    let listener = listener?;
    listener.set_nonblocking(true)?;
    UnixListener::from_std(listener)
}

pub(super) async fn bind(socket: &str) -> io::Result<UnixListener> {
    remove_stale(socket).await?;
    let listener = UnixListener::bind(socket)?;
    fs::set_permissions(socket, Permissions::from_mode(SOCKET_MODE))?;
    Ok(listener)
}

async fn remove_stale(socket: &str) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(socket) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !metadata.file_type().is_socket() {
        return Err(io::Error::other("socket path is not a socket"));
    }
    match timeout(PROBE_TIMEOUT, UnixStream::connect(socket)).await {
        Ok(Ok(_)) => Err(io::Error::other("socket already has a listener")),
        Ok(Err(error)) if error.kind() == io::ErrorKind::ConnectionRefused => {
            fs::remove_file(socket)
        }
        Ok(Err(error)) => Err(error),
        Err(_) => Err(io::Error::from(io::ErrorKind::TimedOut)),
    }
}

pub(super) fn unlink(socket: &str) {
    let _ = fs::remove_file(socket);
}
