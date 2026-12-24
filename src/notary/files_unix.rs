//! Unix descriptor helpers: `open`/`openat` with EINTR retry and errno mapping.
use anyhow::anyhow;
use std::{
    ffi::{CString, OsStr},
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::ffi::OsStrExt,
    },
};

fn retry(mut open: impl FnMut() -> libc::c_int) -> io::Result<File> {
    for _ in 0..8 {
        let fd = open();
        if fd >= 0 {
            // SAFETY: `fd` is a freshly opened descriptor owned by nobody else.
            return Ok(unsafe { File::from_raw_fd(fd) });
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
    Err(io::Error::from(io::ErrorKind::Interrupted))
}

pub fn open_root(flags: libc::c_int) -> io::Result<File> {
    // SAFETY: static NUL-terminated path.
    retry(|| unsafe { libc::open(c"/".as_ptr(), flags) })
}

pub fn open_at(dir: &File, name: &OsStr, flags: libc::c_int) -> io::Result<File> {
    let name = leaf(name)?;
    // SAFETY: valid directory fd and NUL-terminated relative name.
    retry(|| unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, 0 as libc::c_uint) })
}

/// Creates a new owner-only file; any existing entry, symlinks included, fails.
pub fn create_at(dir: &File, name: &OsStr) -> io::Result<File> {
    let name = leaf(name)?;
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: valid directory fd and NUL-terminated relative name.
    retry(|| unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, 0o600 as libc::c_uint) })
}

/// Best-effort removal of a file this process just created.
pub fn unlink_at(dir: &File, name: &OsStr) {
    if let Ok(name) = leaf(name) {
        // SAFETY: valid directory fd and NUL-terminated relative name.
        unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) };
    }
}

fn leaf(name: &OsStr) -> io::Result<CString> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.contains(&b'/') || bytes == b"." || bytes == b".." {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    CString::new(bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

pub fn map_open_error(err: &io::Error, directory: bool) -> anyhow::Error {
    match err.raw_os_error() {
        Some(libc::ELOOP) => anyhow!("{}", super::SYMLINK_MESSAGE),
        Some(libc::ENOTDIR) if directory => anyhow!(
            "file_path directory component is not a directory ({})",
            super::SYMLINK_MESSAGE
        ),
        Some(libc::ENOENT) => anyhow!("file_path does not exist"),
        Some(libc::EACCES | libc::EPERM) => anyhow!("permission denied opening file_path"),
        _ => anyhow!("unable to open file_path"),
    }
}

pub fn clear_nonblock(file: &File) -> anyhow::Result<()> {
    let fd = file.as_raw_fd();
    // SAFETY: fcntl on an owned, open descriptor.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK) } < 0 {
        anyhow::bail!("unable to configure file_path descriptor")
    }
    Ok(())
}
