//! Path safety of the review history database.
//!
//! SQLite holds POSIX advisory locks, and closing any descriptor of a file
//! drops every lock the process holds on it. Nothing here may therefore open,
//! chmod or close a live database, `-wal`, `-shm` or `-journal` file: existing
//! files are only inspected with `fstatat`, and a new database gets its mode
//! before it is linked under the name that SQLite opens.
use super::error_code::UNSAFE_PATH;
use anyhow::{Result, bail};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf, is_separator},
};

#[derive(Debug)]
pub(super) enum ReadTarget {
    /// No database yet, and nothing was created.
    Missing,
    Present(PathBuf),
}

#[derive(Debug)]
pub(super) struct WriteTarget {
    /// Free of symlinks; the only path SQLite may open.
    pub path: PathBuf,
    /// A write-ahead log was present before the database was opened.
    pub wal_present: bool,
}

/// Checks an operator-supplied path without touching the disk. Stricter than
/// the guard itself, which accepts redundant separators.
pub(super) fn validate_override(raw: &OsStr) -> Result<PathBuf> {
    let bytes = raw.as_encoded_bytes();
    let path = Path::new(raw);
    // The first segment is empty, or the drive on Windows.
    let segments: Vec<&[u8]> = bytes
        .split(|byte| is_separator(char::from(*byte)))
        .skip(1)
        .collect();
    let normal = |segment: &&[u8]| !matches!(*segment, b"" | b"." | b"..");
    if bytes.contains(&0)
        || !path.is_absolute()
        || segments.len() < 2
        || !segments.iter().all(normal)
    {
        bail!(
            "{UNSAFE_PATH}: {} must be an absolute, normalized file path",
            super::ENV_DB_PATH
        )
    }
    Ok(path.to_owned())
}

#[cfg(unix)]
pub(super) use unix::{prepare_read, prepare_write};

#[cfg(unix)]
mod unix {
    use super::super::error_code::{UNSAFE_PARENT_DIR, UNSAFE_PATH, UNSAFE_PERMISSIONS};
    use super::{ReadTarget, WriteTarget};
    use anyhow::{Result, anyhow, bail};
    use std::{
        ffi::{CStr, CString, OsStr, OsString},
        fs::File,
        io,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::OsStrExt,
        },
        path::{Component, Path, PathBuf},
    };

    const DIRECTORY_FLAGS: libc::c_int =
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    const CREATE_FLAGS: libc::c_int =
        libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    const PRIVATE_FILE: libc::c_uint = 0o600;
    const COMPANIONS: [&str; 3] = ["-wal", "-shm", "-journal"];

    pub(in crate::review_store) fn prepare_read(path: &Path) -> Result<ReadTarget> {
        let target = Target::new(path)?;
        let Some(parent) = target.open_parent(false)? else {
            return Ok(ReadTarget::Missing);
        };
        check_parent(&parent)?;
        Ok(if target.inspect(&parent)?.database {
            ReadTarget::Present(target.path)
        } else {
            ReadTarget::Missing
        })
    }

    pub(in crate::review_store) fn prepare_write(path: &Path) -> Result<WriteTarget> {
        let target = Target::new(path)?;
        let parent = target
            .open_parent(true)?
            .ok_or_else(|| anyhow!("{UNSAFE_PATH}: the database directory cannot be created"))?;
        check_parent(&parent)?;
        let mut found = target.inspect(&parent)?;
        if !found.database {
            target.create(&parent)?;
            // Also covers a concurrent creator that won.
            found = target.inspect(&parent)?;
            if !found.database {
                bail!("{UNSAFE_PATH}: the database file disappeared")
            }
        }
        Ok(WriteTarget {
            path: target.path,
            wal_present: found.wal,
        })
    }

    struct Found {
        database: bool,
        wal: bool,
    }

    struct Target {
        path: PathBuf,
        directories: Vec<OsString>,
        name: OsString,
    }

    impl Target {
        /// Normalizes lexically; a symlink is never resolved.
        fn new(path: &Path) -> Result<Self> {
            if !path.is_absolute() {
                bail!("{UNSAFE_PATH}: the database path must be absolute")
            }
            let mut parts = Vec::new();
            for component in path.components() {
                match component {
                    Component::RootDir | Component::CurDir => (),
                    Component::Normal(name) => parts.push(name.to_os_string()),
                    _ => bail!("{UNSAFE_PATH}: the database path must be normalized"),
                }
            }
            // macOS owns these exact root aliases.
            #[cfg(target_os = "macos")]
            if parts
                .first()
                .is_some_and(|name| matches!(name.to_str(), Some("var" | "tmp" | "etc")))
            {
                parts.insert(0, OsString::from("private"));
            }
            let mut path = PathBuf::from("/");
            path.extend(&parts);
            let Some(name) = parts.pop() else {
                bail!("{UNSAFE_PATH}: the database path must name a file")
            };
            Ok(Self {
                path,
                directories: parts,
                name,
            })
        }

        /// Pins the parent directory. `None` when it is missing and `create` is
        /// off. Only directories made here are ever chmodded.
        fn open_parent(&self, create: bool) -> Result<Option<File>> {
            // SAFETY: the root path is static and NUL-terminated.
            let mut directory = owned(|| unsafe { libc::open(c"/".as_ptr(), DIRECTORY_FLAGS) })
                .map_err(|_| unsafe_directory())?;
            for part in &self.directories {
                let name = c_name(part)?;
                directory = match open_directory(&directory, &name) {
                    Ok(next) => next,
                    Err(error) if error.kind() != io::ErrorKind::NotFound => {
                        return Err(unsafe_directory());
                    }
                    Err(_) if !create => return Ok(None),
                    Err(_) => make_directory(&directory, &name)?,
                };
            }
            Ok(Some(directory))
        }

        fn inspect(&self, parent: &File) -> Result<Found> {
            let database = private_file_exists(parent, &c_name(&self.name)?)?;
            let mut wal = false;
            for suffix in COMPANIONS {
                let mut name = self.name.clone();
                name.push(suffix);
                let exists = private_file_exists(parent, &c_name(&name)?)?;
                wal |= exists && suffix == "-wal";
            }
            Ok(Found { database, wal })
        }

        /// Publishes an empty private file, unless another creator was faster.
        fn create(&self, parent: &File) -> Result<()> {
            let failed = || anyhow!("{UNSAFE_PATH}: the database file cannot be created");
            let name = c_name(&self.name)?;
            let temporary = CString::new(format!(".asc-reviews-{}.tmp", uuid::Uuid::new_v4()))
                .map_err(|_| failed())?;
            // SAFETY: the pinned descriptor and both names outlive every call.
            let file = owned(|| unsafe {
                libc::openat(
                    parent.as_raw_fd(),
                    temporary.as_ptr(),
                    CREATE_FLAGS,
                    PRIVATE_FILE,
                )
            })
            .map_err(|_| failed())?;
            // SAFETY: SQLite has never seen this new file; umask cannot matter.
            let private = unsafe { libc::fchmod(file.as_raw_fd(), 0o600) } == 0;
            // Closed before it is linked, so no lock can depend on it.
            drop(file);
            // SAFETY: both names refer to the pinned parent; linkat never
            // replaces an existing entry.
            let linked = private
                && unsafe {
                    libc::linkat(
                        parent.as_raw_fd(),
                        temporary.as_ptr(),
                        parent.as_raw_fd(),
                        name.as_ptr(),
                        0,
                    )
                } == 0;
            let lost_race = private
                && !linked
                && io::Error::last_os_error().kind() == io::ErrorKind::AlreadyExists;
            // SAFETY: removes only the temporary entry created above.
            unsafe { libc::unlinkat(parent.as_raw_fd(), temporary.as_ptr(), 0) };
            if linked {
                // The file is still empty, so losing it in a crash is harmless.
                let _ = parent.sync_all();
            } else if !lost_race {
                return Err(failed());
            }
            Ok(())
        }
    }

    fn unsafe_directory() -> anyhow::Error {
        anyhow!(
            "{UNSAFE_PATH}: every directory of the database path must be readable and not a symlink"
        )
    }

    fn c_name(name: &OsStr) -> Result<CString> {
        CString::new(name.as_bytes())
            .map_err(|_| anyhow!("{UNSAFE_PATH}: the database path contains a NUL byte"))
    }

    /// Takes ownership of the descriptor from `open`, retrying interruptions.
    fn owned(mut open: impl FnMut() -> libc::c_int) -> io::Result<File> {
        loop {
            let fd = open();
            if fd >= 0 {
                // SAFETY: a successful open returns an owned descriptor.
                return Ok(unsafe { File::from_raw_fd(fd) });
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    fn open_directory(parent: &File, name: &CStr) -> io::Result<File> {
        // SAFETY: the pinned descriptor and the name outlive the call.
        owned(|| unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), DIRECTORY_FLAGS) })
    }

    fn make_directory(parent: &File, name: &CStr) -> Result<File> {
        // SAFETY: creates only the named entry under the pinned directory.
        let created = unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } == 0;
        if !created && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists {
            bail!("{UNSAFE_PATH}: the database directory cannot be created")
        }
        let directory = open_directory(parent, name).map_err(|_| unsafe_directory())?;
        // SAFETY: changes only the directory this call created.
        if created && unsafe { libc::fchmod(directory.as_raw_fd(), 0o700) } != 0 {
            bail!("{UNSAFE_PATH}: the database directory cannot be made private")
        }
        Ok(directory)
    }

    fn check_parent(parent: &File) -> Result<()> {
        // SAFETY: `stat` is plain data that fstat fills on success.
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: the descriptor is live and `stat` is writable.
        let read = unsafe { libc::fstat(parent.as_raw_fd(), &mut stat) } == 0;
        // SAFETY: geteuid has no preconditions.
        let user = unsafe { libc::geteuid() };
        if !read
            || stat.st_mode & libc::S_IFMT != libc::S_IFDIR
            || stat.st_uid != user
            || stat.st_mode & 0o022 != 0
        {
            bail!(
                "{UNSAFE_PARENT_DIR}: the database directory must belong to the current user and \
                 not be writable by group or others"
            )
        }
        Ok(())
    }

    /// `false` when the entry is missing, an error unless it is a private file.
    fn private_file_exists(parent: &File, name: &CStr) -> Result<bool> {
        // SAFETY: `stat` is plain data that fstatat fills on success.
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: the pinned descriptor, name and `stat` outlive the call.
        let result = unsafe {
            libc::fstatat(
                parent.as_raw_fd(),
                name.as_ptr(),
                &mut stat,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if result != 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::NotFound {
                return Ok(false);
            }
            bail!("{UNSAFE_PATH}: a database file cannot be inspected")
        }
        if stat.st_mode & libc::S_IFMT != libc::S_IFREG {
            bail!("{UNSAFE_PATH}: the database and its companions must be regular files")
        }
        // SAFETY: geteuid has no preconditions.
        if stat.st_uid != unsafe { libc::geteuid() } || stat.st_mode & 0o077 != 0 {
            bail!(
                "{UNSAFE_PERMISSIONS}: the database and its companions must belong to the current \
                 user and have mode 600"
            )
        }
        Ok(true)
    }
}

#[cfg(not(unix))]
pub(super) use portable::{prepare_read, prepare_write};

/// Without POSIX modes only the shape of the path and the file type are checked.
#[cfg(not(unix))]
mod portable {
    use super::super::error_code::UNSAFE_PATH;
    use super::{ReadTarget, WriteTarget};
    use anyhow::{Result, anyhow, bail};
    use std::{
        ffi::OsString,
        fs, io,
        path::{Component, Path, PathBuf},
    };

    pub(in crate::review_store) fn prepare_read(path: &Path) -> Result<ReadTarget> {
        check_shape(path)?;
        Ok(if regular_file_exists(path)? {
            ReadTarget::Present(path.to_owned())
        } else {
            ReadTarget::Missing
        })
    }

    pub(in crate::review_store) fn prepare_write(path: &Path) -> Result<WriteTarget> {
        check_shape(path)?;
        if !regular_file_exists(path)? {
            let failed = || anyhow!("{UNSAFE_PATH}: the database file cannot be created");
            fs::create_dir_all(path.parent().ok_or_else(failed)?).map_err(|_| failed())?;
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(_) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(_) => return Err(failed()),
            }
        }
        let mut wal = OsString::from(path);
        wal.push("-wal");
        Ok(WriteTarget {
            path: path.to_owned(),
            wal_present: regular_file_exists(&PathBuf::from(wal))?,
        })
    }

    fn check_shape(path: &Path) -> Result<()> {
        let normalized = !path
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::CurDir));
        if !path.is_absolute() || !normalized || path.file_name().is_none() {
            bail!("{UNSAFE_PATH}: the database path must be absolute and normalized")
        }
        Ok(())
    }

    fn regular_file_exists(path: &Path) -> Result<bool> {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            _ => bail!("{UNSAFE_PATH}: the database must be a regular file"),
        }
    }
}
