use std::fs::File;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use rustix::fs::{Mode, OFlags};
use zeroize::Zeroizing;

#[derive(Debug)]
pub enum PrivateFileError {
    Open(std::io::Error),
    Metadata(std::io::Error),
    NotPrivate,
    Unreadable,
}

pub fn read(path: &Path, limit: usize) -> Result<Zeroizing<Vec<u8>>, PrivateFileError> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(
        rustix::fs::open(path, flags, Mode::empty())
            .map_err(|errno| PrivateFileError::Open(errno.into()))?,
    );
    let metadata = file.metadata().map_err(PrivateFileError::Metadata)?;
    let mode = metadata.permissions().mode() & 0o777;
    let bytes = u64::try_from(limit).unwrap_or(u64::MAX);
    if !metadata.is_file() || !matches!(mode, 0o400 | 0o440) || metadata.len() > bytes {
        return Err(PrivateFileError::NotPrivate);
    }
    let mut raw = Zeroizing::new(Vec::with_capacity(limit.saturating_add(1)));
    let read = file.take(bytes.saturating_add(1)).read_to_end(&mut raw);
    if read.is_err() || raw.len() > limit {
        return Err(PrivateFileError::Unreadable);
    }
    Ok(raw)
}
