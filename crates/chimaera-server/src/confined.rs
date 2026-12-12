//! Folder-confined file access: a folder opened once, and every name in it
//! or beneath it opened, created, listed, renamed or removed through that
//! open folder, never through a link. Plugin output folders, data packs,
//! tool unpacks, package writes, owner files and ticketed downloads all go
//! through here.
//!
//! - Unix: rustix `*at` calls on the folder's descriptor, every component
//!   opened `O_NOFOLLOW` (a link is refused with `ELOOP`, never followed).
//! - Windows: cap-std on the folder's handle, which resolves every name
//!   beneath it and follows no symbolic link or junction out of it. A
//!   no-follow open ([`open_nofollow`], [`open_beneath`]) opens a reparse
//!   point as itself: a name surrogate (symlink, junction) is refused, and
//!   any other (a OneDrive online-only file, a deduplicated file) is opened
//!   again through its filter so it reads as its content, not its stub.
//!
//! Folders are not given modes on Windows: files inherit the folder's ACL.
//! A rename on Windows is cap-std's (by path beneath the folder) except
//! [`Dir::rename_into`], which renames the open file by its handle.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::path::{Component, Path};
use std::time::SystemTime;

#[cfg(unix)]
use rustix::fs::{AtFlags, FileType, Mode, OFlags};

/// Names read from a folder before they are removed and it is read again
/// ([`Dir::remove_tree`]).
pub(crate) const REMOVE_BATCH: usize = 256;

/// What the last component of [`open_beneath`] / [`open_nofollow`] must be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Beneath {
    /// A directory.
    Dir,
    /// Anything, opened read-only (non-blocking on Unix, so a FIFO planted
    /// in the walk cannot park the worker); callers classify it by its
    /// metadata.
    Any,
}

#[cfg(unix)]
impl Beneath {
    fn flags(self) -> OFlags {
        match self {
            Beneath::Dir => OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Beneath::Any => OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        }
    }
}

/// Open `path` itself, refusing a link (symlink, or on Windows a junction
/// or any other name-surrogate reparse point) at its last component; the
/// components before it resolve as usual.
pub(crate) fn open_nofollow(path: &Path, kind: Beneath) -> io::Result<File> {
    #[cfg(unix)]
    {
        Ok(File::from(rustix::fs::open(
            path,
            kind.flags(),
            Mode::empty(),
        )?))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        // OPEN_REPARSE_POINT opens a link itself instead of its target, so
        // the metadata check below sees it; BACKUP_SEMANTICS lets a
        // directory open at all.
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        refuse_links(file, kind)
    }
}

/// A directory opened by path, following links as `File::open` does: the
/// root a confined walk starts from. Windows needs backup semantics to open
/// a directory at all.
pub(crate) fn open_dir_path(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        File::open(path)
    }
    #[cfg(windows)]
    {
        cap_std::fs::Dir::open_ambient_dir(path, cap_std::ambient_authority())
            .map(cap_std::fs::Dir::into_std_file)
    }
}

/// `dir` (an open directory) as a cap-std directory: every path through it
/// resolves beneath it, and a link that would leave it is an error.
#[cfg(windows)]
pub(crate) fn cap_dir(dir: &File) -> io::Result<cap_std::fs::Dir> {
    Ok(cap_std::fs::Dir::from_std_file(dir.try_clone()?))
}

/// The last check of a Windows no-follow open: a handle opened on a link
/// itself is refused, and `Dir` must be a directory.
///
/// `FILE_FLAG_OPEN_REPARSE_POINT` opens every reparse point as itself, not
/// only links, and a read through such a handle skips the filter that owns
/// the tag: a OneDrive online-only file (Cloud Files), a deduplicated file
/// or an App Execution Alias reads as its empty stub. Only a name surrogate
/// (symlink, junction: what `is_symlink` means on Windows) is a link, so any
/// other reparse point is opened again through its filter, relative to this
/// handle (`ReOpenFile`, no path lookup to race).
#[cfg(windows)]
fn refuse_links(file: File, kind: Beneath) -> io::Result<File> {
    let meta = file.metadata()?;
    if meta.file_type().is_symlink() {
        return Err(io::Error::other(LinkRefused));
    }
    let file = if is_reparse_point(&meta) {
        reopen_through_filter(&file)?
    } else {
        file
    };
    if kind == Beneath::Dir && !meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "not a directory",
        ));
    }
    Ok(file)
}

/// The error a no-follow open gives for a link on Windows, typed so
/// [`is_link_refusal`] can tell it from every other failure.
#[cfg(windows)]
#[derive(Debug)]
struct LinkRefused;

#[cfg(windows)]
impl std::fmt::Display for LinkRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a symbolic link or junction (links are never followed here)")
    }
}

#[cfg(windows)]
impl std::error::Error for LinkRefused {}

#[cfg(windows)]
fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// `file` opened again, read-only, with reparse processing: the tag's
/// filter (Cloud Files, dedup) serves the data, and a tag nothing on this
/// machine handles fails as a plain open of the path would.
#[cfg(windows)]
fn reopen_through_filter(file: &File) -> io::Result<File> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        ReOpenFile, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    };
    // SAFETY: the handle is a live file handle `file` owns for this call;
    // ReOpenFile returns a new handle (or INVALID_HANDLE_VALUE) we take.
    let handle = unsafe {
        ReOpenFile(
            file.as_raw_handle(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_FLAG_BACKUP_SEMANTICS,
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a fresh, valid handle owned by nothing else.
    Ok(File::from(unsafe { OwnedHandle::from_raw_handle(handle) }))
}

/// Open `relative` by walking from an already-open root descriptor. Every
/// intermediate and final component is no-follow (`O_NOFOLLOW`; on Windows
/// a cap-std open that refuses junctions and other reparse points); no
/// path lookup is ever restarted from the process cwd after the root is
/// anchored.
pub(crate) fn open_beneath(root: &File, relative: &Path, kind: Beneath) -> io::Result<File> {
    if relative.as_os_str().is_empty() {
        return root.try_clone();
    }
    #[cfg(unix)]
    {
        let mut directory = root.try_clone()?;
        let mut components = relative.components().peekable();
        while let Some(component) = components.next() {
            let Component::Normal(name) = component else {
                return Err(non_normal());
            };
            let flags = if components.peek().is_none() {
                kind.flags()
            } else {
                Beneath::Dir.flags()
            };
            directory = File::from(
                rustix::fs::openat(&directory, name, flags, Mode::empty())
                    .map_err(io::Error::from)?,
            );
        }
        Ok(directory)
    }
    #[cfg(windows)]
    {
        open_beneath_cap(&cap_dir(root)?, relative, kind)
    }
}

/// Windows' [`open_beneath`] from a cap-std directory.
#[cfg(windows)]
fn open_beneath_cap(root: &cap_std::fs::Dir, relative: &Path, kind: Beneath) -> io::Result<File> {
    use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
    if relative.as_os_str().is_empty() {
        return Ok(root.try_clone()?.into_std_file());
    }
    let mut held: Option<cap_std::fs::Dir> = None;
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err(non_normal());
        };
        let directory = held.as_ref().unwrap_or(root);
        if components.peek().is_some() {
            let sub = directory.open_dir_nofollow(name);
            held = Some(sub.map_err(|err| link_or(directory, name, err))?);
            continue;
        }
        let file = match kind {
            Beneath::Dir => directory
                .open_dir_nofollow(name)
                .map_err(|err| link_or(directory, name, err))?
                .into_std_file(),
            // A file open refuses a directory on Windows; retry as one,
            // keeping the first error for a name that is neither.
            Beneath::Any => {
                let mut options = cap_std::fs::OpenOptions::new();
                options.read(true).follow(FollowSymlinks::No);
                match directory.open_with(name, &options) {
                    Ok(file) => file.into_std(),
                    Err(err) => match directory.open_dir_nofollow(name) {
                        Ok(sub) => sub.into_std_file(),
                        Err(_) => return Err(link_or(directory, name, err)),
                    },
                }
            }
        };
        return refuse_links(file, kind);
    }
    Err(non_normal())
}

/// `err`, or the link refusal when `name` is a symbolic link or junction:
/// cap-std fails such an open in the system's words (a junction: "Access is
/// denied") before [`refuse_links`] is given a handle to look at.
#[cfg(windows)]
fn link_or(directory: &cap_std::fs::Dir, name: &OsStr, err: io::Error) -> io::Error {
    match directory.symlink_metadata(name) {
        Ok(meta) if meta.file_type().is_symlink() => io::Error::other(LinkRefused),
        _ => err,
    }
}

fn non_normal() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "zip path contains a non-normal component",
    )
}

/// Whether `err` is a no-follow open refusing a link (Unix: `ELOOP`, or
/// `ENOTDIR` where a link or a file stood for a folder on the way; Windows:
/// the error [`refuse_links`] gives for a symbolic link or junction).
pub(crate) fn is_link_refusal(err: &io::Error) -> bool {
    #[cfg(unix)]
    {
        matches!(
            rustix::io::Errno::from_io_error(err),
            Some(rustix::io::Errno::LOOP) | Some(rustix::io::Errno::NOTDIR)
        )
    }
    #[cfg(windows)]
    {
        err.get_ref().is_some_and(|inner| inner.is::<LinkRefused>())
    }
}

/// A name's length as the filesystem limits it: bytes on Unix, UTF-16
/// units on Windows.
pub(crate) fn name_len(name: &OsStr) -> usize {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        name.as_bytes().len()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        name.encode_wide().count()
    }
}

/// What a name in a folder is, the link itself rather than its target.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Dir,
    File,
    /// A symbolic link; on Windows also a junction or any other name
    /// surrogate (a mounted volume included).
    Link,
    /// A device, a FIFO, a socket, or a reparse point that is none of the
    /// above.
    Other,
}

/// A name's metadata, its link's own rather than the target's.
pub(crate) struct Stat {
    pub(crate) kind: Kind,
    /// Its modification time (whole seconds on Unix), when it can be told.
    pub(crate) modified: Option<SystemTime>,
    /// The device it is on (Unix; None on Windows, where another volume in
    /// a folder is a reparse point, so a [`Kind::Link`]).
    dev: Option<i128>,
}

/// How [`Dir::create_file`] treats a name already there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Create {
    /// Fail with `AlreadyExists`.
    New,
    /// Truncate a regular file there (never a link).
    Truncate,
}

/// An open folder: every method works on a name in it, none follows a link
/// at that name, and every path walk ([`Dir::open_beneath`]) stays beneath
/// it.
#[derive(Debug)]
pub(crate) struct Dir {
    #[cfg(unix)]
    fd: File,
    #[cfg(windows)]
    dir: cap_std::fs::Dir,
}

impl Dir {
    /// The folder at `path`, its own path resolved as usual (links in it
    /// included): where a confined walk starts.
    pub(crate) fn open(path: &Path) -> io::Result<Dir> {
        #[cfg(unix)]
        {
            Ok(Dir {
                fd: File::from(rustix::fs::open(
                    path,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                    Mode::empty(),
                )?),
            })
        }
        #[cfg(windows)]
        {
            Ok(Dir {
                dir: cap_std::fs::Dir::open_ambient_dir(path, cap_std::ambient_authority())?,
            })
        }
    }

    /// An already-open directory.
    pub(crate) fn from_file(file: File) -> Dir {
        #[cfg(unix)]
        {
            Dir { fd: file }
        }
        #[cfg(windows)]
        {
            Dir {
                dir: cap_std::fs::Dir::from_std_file(file),
            }
        }
    }

    pub(crate) fn try_clone(&self) -> io::Result<Dir> {
        #[cfg(unix)]
        {
            Ok(Dir {
                fd: self.fd.try_clone()?,
            })
        }
        #[cfg(windows)]
        {
            Ok(Dir {
                dir: self.dir.try_clone()?,
            })
        }
    }

    /// The folder's own handle, as a file.
    fn file(&self) -> io::Result<File> {
        #[cfg(unix)]
        {
            self.fd.try_clone()
        }
        #[cfg(windows)]
        {
            Ok(self.dir.try_clone()?.into_std_file())
        }
    }

    /// Flush the folder (best effort: some filesystems refuse).
    pub(crate) fn sync(&self) -> io::Result<()> {
        self.file()?.sync_all()
    }

    /// `relative` beneath this folder, no link at any component
    /// ([`open_beneath`]).
    pub(crate) fn open_beneath(&self, relative: &Path, kind: Beneath) -> io::Result<File> {
        #[cfg(unix)]
        {
            open_beneath(&self.fd, relative, kind)
        }
        #[cfg(windows)]
        {
            open_beneath_cap(&self.dir, relative, kind)
        }
    }

    /// The folder `relative` beneath this one, no link at any component.
    pub(crate) fn open_dir_beneath(&self, relative: &Path) -> io::Result<Dir> {
        Ok(Dir::from_file(self.open_beneath(relative, Beneath::Dir)?))
    }

    /// The folder `name` in this one, never through a link.
    pub(crate) fn open_dir(&self, name: impl AsRef<OsStr>) -> io::Result<Dir> {
        let name = name.as_ref();
        #[cfg(unix)]
        {
            Ok(Dir {
                fd: File::from(rustix::fs::openat(
                    &self.fd,
                    name,
                    Beneath::Dir.flags(),
                    Mode::empty(),
                )?),
            })
        }
        #[cfg(windows)]
        {
            use cap_fs_ext::DirExt;
            Ok(Dir {
                dir: self.dir.open_dir_nofollow(name)?,
            })
        }
    }

    /// The names in this folder (never `.` or `..`), in the order the
    /// filesystem gives them.
    pub(crate) fn entries(&self) -> io::Result<Names> {
        #[cfg(unix)]
        {
            Ok(Names {
                inner: rustix::fs::Dir::read_from(&self.fd)?,
            })
        }
        #[cfg(windows)]
        {
            Ok(Names {
                inner: self.dir.entries()?,
            })
        }
    }

    /// What `name` is, the link itself rather than its target.
    pub(crate) fn stat(&self, name: impl AsRef<OsStr>) -> io::Result<Stat> {
        let name = name.as_ref();
        #[cfg(unix)]
        {
            let st = rustix::fs::statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW)?;
            let kind = match FileType::from_raw_mode(st.st_mode) {
                FileType::Directory => Kind::Dir,
                FileType::RegularFile => Kind::File,
                FileType::Symlink => Kind::Link,
                _ => Kind::Other,
            };
            let secs = i128::from(st.st_mtime).clamp(0, i128::from(u64::MAX)) as u64;
            Ok(Stat {
                kind,
                modified: SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(secs)),
                dev: Some(i128::from(st.st_dev)),
            })
        }
        #[cfg(windows)]
        {
            let meta = self.dir.symlink_metadata(name)?;
            let ty = meta.file_type();
            let kind = if ty.is_symlink() {
                Kind::Link
            } else if ty.is_dir() {
                Kind::Dir
            } else if ty.is_file() {
                Kind::File
            } else {
                Kind::Other
            };
            Ok(Stat {
                kind,
                modified: meta
                    .modified()
                    .ok()
                    .map(cap_std::time::SystemTime::into_std),
                dev: None,
            })
        }
    }

    /// The device this folder is on (Unix; None on Windows).
    fn device(&self) -> io::Result<Option<i128>> {
        #[cfg(unix)]
        {
            Ok(Some(i128::from(rustix::fs::fstat(&self.fd)?.st_dev)))
        }
        #[cfg(windows)]
        {
            Ok(None)
        }
    }

    /// Make the folder `name` (`mode` on Unix, before the umask). An
    /// existing one is `AlreadyExists`.
    pub(crate) fn create_dir(&self, name: impl AsRef<OsStr>, mode: u32) -> io::Result<()> {
        let name = name.as_ref();
        #[cfg(unix)]
        {
            Ok(rustix::fs::mkdirat(
                &self.fd,
                name,
                Mode::from_raw_mode(mode as rustix::fs::RawMode),
            )?)
        }
        #[cfg(windows)]
        {
            let _ = mode;
            self.dir.create_dir(name)
        }
    }

    /// Open the regular file `name` for writing, made if missing, never
    /// through a link (`mode` on Unix, before the umask).
    pub(crate) fn create_file(
        &self,
        name: impl AsRef<OsStr>,
        how: Create,
        mode: u32,
    ) -> io::Result<File> {
        let name = name.as_ref();
        #[cfg(unix)]
        {
            let how = match how {
                Create::New => OFlags::EXCL,
                Create::Truncate => OFlags::TRUNC,
            };
            Ok(File::from(rustix::fs::openat(
                &self.fd,
                name,
                OFlags::WRONLY | OFlags::CREATE | how | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_raw_mode(mode as rustix::fs::RawMode),
            )?))
        }
        #[cfg(windows)]
        {
            use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
            let _ = mode;
            let mut options = cap_std::fs::OpenOptions::new();
            options.write(true).follow(FollowSymlinks::No);
            if how == Create::New {
                options.create_new(true);
            } else {
                options.create(true).truncate(true);
            }
            self.dir
                .open_with(name, &options)
                .map(cap_std::fs::File::into_std)
        }
    }

    /// The file `name`, for reading, never through a link.
    pub(crate) fn open_file(&self, name: impl AsRef<OsStr>) -> io::Result<File> {
        let name = name.as_ref();
        #[cfg(unix)]
        {
            Ok(File::from(rustix::fs::openat(
                &self.fd,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?))
        }
        #[cfg(windows)]
        {
            use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
            let mut options = cap_std::fs::OpenOptions::new();
            options.read(true).follow(FollowSymlinks::No);
            self.dir
                .open_with(name, &options)
                .map(cap_std::fs::File::into_std)
        }
    }

    /// Remove the file `name` (a link itself on Unix, never its target).
    pub(crate) fn remove_file(&self, name: impl AsRef<OsStr>) -> io::Result<()> {
        let name = name.as_ref();
        #[cfg(unix)]
        {
            Ok(rustix::fs::unlinkat(&self.fd, name, AtFlags::empty())?)
        }
        #[cfg(windows)]
        {
            self.dir.remove_file(name)
        }
    }

    /// Remove the link `name` itself, never what it points at (on Windows a
    /// symlink to a folder or a junction too).
    pub(crate) fn remove_link(&self, name: impl AsRef<OsStr>) -> io::Result<()> {
        let name = name.as_ref();
        #[cfg(unix)]
        {
            Ok(rustix::fs::unlinkat(&self.fd, name, AtFlags::empty())?)
        }
        #[cfg(windows)]
        {
            use cap_fs_ext::DirExt;
            self.dir.remove_file_or_symlink(name)
        }
    }

    /// Remove the empty folder `name`.
    pub(crate) fn remove_dir(&self, name: impl AsRef<OsStr>) -> io::Result<()> {
        let name = name.as_ref();
        #[cfg(unix)]
        {
            Ok(rustix::fs::unlinkat(&self.fd, name, AtFlags::REMOVEDIR)?)
        }
        #[cfg(windows)]
        {
            self.dir.remove_dir(name)
        }
    }

    /// Rename `from` in this folder to `to` in `to_dir`, replacing a file
    /// there.
    pub(crate) fn rename(
        &self,
        from: impl AsRef<OsStr>,
        to_dir: &Dir,
        to: impl AsRef<OsStr>,
    ) -> io::Result<()> {
        let (from, to) = (from.as_ref(), to.as_ref());
        #[cfg(unix)]
        {
            Ok(rustix::fs::renameat(&self.fd, from, &to_dir.fd, to)?)
        }
        #[cfg(windows)]
        {
            self.dir.rename(from, &to_dir.dir, to)
        }
    }

    /// Move the file `from` onto `to` within this folder. With `replace`
    /// off a file that is there is never replaced: `Ok(false)` then.
    ///
    /// Unix: `renameat`, `RENAME_NOREPLACE` where the filesystem has it.
    /// Windows: `from`, opened beneath this folder without following a
    /// link, is renamed by its handle (`FileRenameInfo`) to `to` in the
    /// folder this one names now; with `ReplaceIfExists` off it fails with
    /// `ERROR_ALREADY_EXISTS` on a file that is there. The destination is a
    /// full path taken from this folder's handle: kernel32 resolves a bare
    /// name against the process's current folder and refuses a name
    /// relative to a `RootDirectory` handle.
    pub(crate) fn rename_into(
        &self,
        from: impl AsRef<OsStr>,
        to: impl AsRef<OsStr>,
        replace: bool,
    ) -> io::Result<bool> {
        let (from, to) = (from.as_ref(), to.as_ref());
        #[cfg(unix)]
        {
            use rustix::fs::RenameFlags;
            let renamed = if replace {
                rustix::fs::renameat(&self.fd, from, &self.fd, to)
            } else {
                match rustix::fs::renameat_with(
                    &self.fd,
                    from,
                    &self.fd,
                    to,
                    RenameFlags::NOREPLACE,
                ) {
                    Err(rustix::io::Errno::EXIST) => return Ok(false),
                    Err(
                        rustix::io::Errno::INVAL
                        | rustix::io::Errno::NOSYS
                        | rustix::io::Errno::NOTSUP,
                    ) => rustix::fs::renameat(&self.fd, from, &self.fd, to),
                    other => other,
                }
            };
            renamed?;
            Ok(true)
        }
        #[cfg(windows)]
        {
            use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
            use cap_std::fs::OpenOptionsExt;
            use std::os::windows::ffi::OsStrExt;
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS;
            use windows_sys::Win32::Storage::FileSystem::{
                FileRenameInfo, SetFileInformationByHandle, DELETE, FILE_READ_ATTRIBUTES,
                FILE_RENAME_INFO,
            };

            // Read-attributes: cap-std stats the handle to refuse a link.
            let mut options = cap_std::fs::OpenOptions::new();
            options
                .access_mode(DELETE | FILE_READ_ATTRIBUTES)
                .follow(FollowSymlinks::No);
            let temp = self.dir.open_with(from, &options)?.into_std();
            let to: Vec<u16> = to.encode_wide().collect();
            let dest = join_final(final_path(&self.dir)?, &to);
            let name_bytes = dest.len() * 2;
            let size = std::mem::offset_of!(FILE_RENAME_INFO, FileName) + name_bytes;
            // u64 words keep the struct's handle field aligned; the extra
            // word leaves room for a terminator the call doesn't need but
            // tolerates.
            let mut buf = vec![0u64; size.div_ceil(8) + 1];
            let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
            // SAFETY: `buf` is zeroed, aligned for FILE_RENAME_INFO and holds
            // its header plus `dest`; the name is copied in bounds, and the
            // handle is the open temp's for the whole call.
            let ok = unsafe {
                (*info).Anonymous.ReplaceIfExists = replace;
                (*info).FileNameLength = name_bytes as u32;
                std::ptr::copy_nonoverlapping(
                    dest.as_ptr(),
                    std::ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
                    dest.len(),
                );
                SetFileInformationByHandle(
                    temp.as_raw_handle(),
                    FileRenameInfo,
                    info.cast(),
                    (buf.len() * 8) as u32,
                )
            };
            if ok == 0 {
                let err = io::Error::last_os_error();
                if !replace && err.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) {
                    return Ok(false);
                }
                return Err(err);
            }
            Ok(true)
        }
    }

    /// Remove `name` and everything beneath it, never through a link: a
    /// folder is opened no-follow and emptied by its own handle, anything
    /// else (a link included, on Windows a junction or a mounted volume) is
    /// removed itself. A folder on another device than this one (a mount;
    /// Unix) is refused, not entered, and so is one more than `depth_max`
    /// folders deep. Names are read in batches before they are removed, so
    /// removing never disturbs the listing; a batch of which nothing could
    /// be found is an error, not another pass. Whether `name` was there
    /// (false also when another remover took it meanwhile).
    pub(crate) fn remove_tree(
        &self,
        name: impl AsRef<OsStr>,
        depth_max: usize,
    ) -> io::Result<bool> {
        let top = self.device()?;
        self.remove_tree_in(name.as_ref(), top, 0, depth_max)
    }

    fn remove_tree_in(
        &self,
        name: &OsStr,
        top: Option<i128>,
        depth: usize,
        depth_max: usize,
    ) -> io::Result<bool> {
        let not_found = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
        let gone = |r: io::Result<()>| match r {
            Ok(()) => Ok(true),
            Err(e) if not_found(&e) => Ok(false),
            Err(e) => Err(e),
        };
        let stat = match self.stat(name) {
            Ok(stat) => stat,
            Err(e) if not_found(&e) => return Ok(false),
            Err(e) => return Err(e),
        };
        match stat.kind {
            Kind::Dir => {}
            Kind::Link => return gone(self.remove_link(name)),
            Kind::File | Kind::Other => return gone(self.remove_file_in_tree(name)),
        }
        if stat.dev != top {
            return Err(errors::cross_device());
        }
        if depth >= depth_max {
            return Err(errors::too_deep(depth_max));
        }
        let sub = match self.open_dir(name) {
            Ok(sub) => sub,
            Err(e) if not_found(&e) => return Ok(false),
            Err(e) => return Err(e),
        };
        let mut last: Option<Vec<OsString>> = None;
        loop {
            let batch: io::Result<Vec<OsString>> =
                sub.entries().and_then(|n| n.take(REMOVE_BATCH).collect());
            let batch = match batch {
                Ok(batch) => batch,
                // The folder itself went while it was open (Linux says so of
                // a removed folder's listing): the other remover has it.
                Err(e) if not_found(&e) => return Ok(false),
                Err(e) => return Err(e),
            };
            if batch.is_empty() {
                break;
            }
            let mut removed = false;
            for entry in &batch {
                removed |= sub.remove_tree_in(entry, top, depth + 1, depth_max)?;
            }
            // The same names listed again with none of them there to
            // remove: not a folder this can empty. (Another remover taking
            // them first changes the listing, and is not this.)
            if !removed && last.as_ref() == Some(&batch) {
                return Err(errors::stuck());
            }
            last = Some(batch);
        }
        // Windows won't remove a folder a handle still holds.
        drop(sub);
        gone(self.remove_dir(name))
    }

    /// [`Dir::remove_file`] for [`Dir::remove_tree`]. Windows' `DeleteFileW`
    /// refuses a read-only file, which packages unpack (std's
    /// `remove_dir_all` removes them too): its attribute is cleared through a
    /// no-follow handle and the removal tried once more.
    fn remove_file_in_tree(&self, name: &OsStr) -> io::Result<()> {
        let err = match self.remove_file(name) {
            Ok(()) => return Ok(()),
            Err(err) => err,
        };
        #[cfg(windows)]
        if err.kind() == io::ErrorKind::PermissionDenied && self.clear_read_only(name)? {
            return self.remove_file(name);
        }
        Err(err)
    }

    /// Clear `name`'s read-only attribute, by a handle opened beneath this
    /// folder without following a link. Whether it was set.
    #[cfg(windows)]
    fn clear_read_only(&self, name: &OsStr) -> io::Result<bool> {
        use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
        use cap_std::fs::OpenOptionsExt;
        use std::os::windows::fs::MetadataExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileBasicInfo, SetFileInformationByHandle, FILE_ATTRIBUTE_NORMAL,
            FILE_ATTRIBUTE_READONLY, FILE_BASIC_INFO, FILE_READ_ATTRIBUTES, FILE_WRITE_ATTRIBUTES,
        };

        let mut options = cap_std::fs::OpenOptions::new();
        options
            .access_mode(FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)
            .follow(FollowSymlinks::No);
        let file = self.dir.open_with(name, &options)?.into_std();
        let attributes = file.metadata()?.file_attributes();
        if attributes & FILE_ATTRIBUTE_READONLY == 0 {
            return Ok(false);
        }
        // Zero times leave them as they are; zero attributes would too, so
        // a file with no other attribute is set to NORMAL.
        let rest = attributes & !FILE_ATTRIBUTE_READONLY;
        let info = FILE_BASIC_INFO {
            CreationTime: 0,
            LastAccessTime: 0,
            LastWriteTime: 0,
            ChangeTime: 0,
            FileAttributes: if rest == 0 {
                FILE_ATTRIBUTE_NORMAL
            } else {
                rest
            },
        };
        // SAFETY: `info` is a whole FILE_BASIC_INFO, its size passed with
        // it, and the handle is `file`'s for the call.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileBasicInfo,
                std::ptr::addr_of!(info).cast(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(true)
    }

    /// Point `name` at `target` in one step: `tmp` (a name of the caller's;
    /// one a stop left is removed first) is made, then renamed over `name`,
    /// so a reader sees the old target or the new one, never none. A
    /// symbolic link on Unix; on Windows, where a link needs Developer Mode
    /// or an administrator, a small file holding the target. A failure
    /// leaves no `tmp`.
    pub(crate) fn point(
        &self,
        name: impl AsRef<OsStr>,
        tmp: impl AsRef<OsStr>,
        target: &str,
    ) -> io::Result<()> {
        let (name, tmp) = (name.as_ref(), tmp.as_ref());
        match self.remove_file(tmp) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let made = {
            #[cfg(unix)]
            {
                rustix::fs::symlinkat(target, &self.fd, tmp).map_err(io::Error::from)
            }
            #[cfg(windows)]
            {
                use std::io::Write;
                self.create_file(tmp, Create::New, 0o644)
                    .and_then(|mut file| file.write_all(target.as_bytes()))
            }
        };
        made.and_then(|()| self.rename(tmp, self, name))
            .inspect_err(|_| {
                let _ = self.remove_file(tmp);
            })
    }

    /// What `name` points at, as [`Dir::point`] wrote it: a link's target
    /// (Unix), or the small file's text, trimmed (Windows). At most `max`
    /// bytes; anything else (no such name, not a link or not a small plain
    /// file, empty, longer, not UTF-8) is an error, `NotFound` only when
    /// nothing is there.
    pub(crate) fn read_pointer(&self, name: impl AsRef<OsStr>, max: usize) -> io::Result<String> {
        let name = name.as_ref();
        let not_one = || io::Error::new(io::ErrorKind::InvalidData, "not a pointer");
        #[cfg(unix)]
        let text = rustix::fs::readlinkat(&self.fd, name, Vec::new())?
            .into_string()
            .map_err(|_| not_one())?;
        #[cfg(windows)]
        let text = {
            use std::io::Read;
            let file = self.open_beneath(Path::new(name), Beneath::Any)?;
            let meta = file.metadata()?;
            if !meta.is_file() || meta.len() > max as u64 {
                return Err(not_one());
            }
            let mut text = String::new();
            file.take(max as u64 + 1)
                .read_to_string(&mut text)
                .map_err(|_| not_one())?;
            text.trim().to_string()
        };
        if text.is_empty() || text.len() > max {
            return Err(not_one());
        }
        Ok(text)
    }

    /// Make the symbolic link `name` to `target` (Unix only: Windows makes
    /// none, a link needs privileges there).
    #[cfg(unix)]
    pub(crate) fn symlink(&self, target: &str, name: impl AsRef<OsStr>) -> io::Result<()> {
        Ok(rustix::fs::symlinkat(target, &self.fd, name.as_ref())?)
    }
}

/// The folder `dir` names now, as a `\\?\` path in UTF-16 (no terminator).
#[cfg(windows)]
fn final_path(dir: &impl std::os::windows::io::AsRawHandle) -> io::Result<Vec<u16>> {
    use windows_sys::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_DOS};
    let mut buf = vec![0u16; 512];
    loop {
        // SAFETY: the handle is `dir`'s for the call, and the buffer's
        // length is passed with it.
        let n = unsafe {
            GetFinalPathNameByHandleW(
                dir.as_raw_handle(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                VOLUME_NAME_DOS,
            )
        } as usize;
        if n == 0 {
            return Err(io::Error::last_os_error());
        }
        if n < buf.len() {
            buf.truncate(n);
            return Ok(buf);
        }
        // Too small: `n` is the size needed, terminator included.
        buf = vec![0u16; n];
    }
}

/// `name` beneath the folder `base` names ([`final_path`]). A volume's root
/// comes back as `\\?\D:\`, already ending in the separator, and a `\\?\`
/// path is taken as written: a second separator would be an empty part the
/// rename refuses.
#[cfg(windows)]
fn join_final(mut base: Vec<u16>, name: &[u16]) -> Vec<u16> {
    let sep = u16::from(b'\\');
    if base.last() != Some(&sep) {
        base.push(sep);
    }
    base.extend_from_slice(name);
    base
}

/// Whether `child` is `base` or beneath it, both from
/// `chimaera_core::paths::canonicalize`. On Windows that keeps the `\\?\`
/// prefix only on a path too long to write without it, so a long child and a
/// short base are two spellings of one place: a verbatim drive or share is
/// compared as the plain one. Unix: `starts_with`.
pub(crate) fn canonical_beneath(child: &Path, base: &Path) -> bool {
    #[cfg(windows)]
    {
        without_verbatim(child).starts_with(without_verbatim(base))
    }
    #[cfg(unix)]
    {
        child.starts_with(base)
    }
}

/// `path` with a `\\?\D:` or `\\?\UNC\srv\share` start written as `D:` or
/// `\\srv\share`; any other path as it is.
#[cfg(windows)]
fn without_verbatim(path: &Path) -> std::path::PathBuf {
    use std::path::Prefix;
    let mut parts = path.components();
    let start: OsString = match parts.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::VerbatimDisk(drive) => format!("{}:", char::from(drive)).into(),
            Prefix::VerbatimUNC(server, share) => {
                let mut start = OsString::from(r"\\");
                start.push(server);
                start.push(r"\");
                start.push(share);
                start
            }
            _ => return path.to_path_buf(),
        },
        _ => return path.to_path_buf(),
    };
    let mut plain = std::path::PathBuf::from(start);
    // The root (`\`), then each name: a canonical path's names hold no
    // separator, so pushing one adds that one part.
    plain.extend(parts);
    plain
}

/// The names of a folder ([`Dir::entries`]).
pub(crate) struct Names {
    #[cfg(unix)]
    inner: rustix::fs::Dir,
    #[cfg(windows)]
    inner: cap_std::fs::ReadDir,
}

impl Iterator for Names {
    type Item = io::Result<OsString>;

    fn next(&mut self) -> Option<Self::Item> {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            loop {
                let entry = match self.inner.next()? {
                    Ok(entry) => entry,
                    Err(err) => return Some(Err(err.into())),
                };
                let bytes = entry.file_name().to_bytes();
                if bytes == b"." || bytes == b".." {
                    continue;
                }
                return Some(Ok(OsStr::from_bytes(bytes).to_os_string()));
            }
        }
        #[cfg(windows)]
        {
            self.inner
                .next()
                .map(|entry| entry.map(|entry| entry.file_name()))
        }
    }
}

/// The errors [`Dir::remove_tree`] makes, in each platform's own terms.
mod errors {
    use std::io;

    pub(super) fn cross_device() -> io::Error {
        #[cfg(unix)]
        {
            rustix::io::Errno::XDEV.into()
        }
        #[cfg(windows)]
        {
            io::Error::other("a folder on another volume")
        }
    }

    pub(super) fn too_deep(depth_max: usize) -> io::Error {
        #[cfg(unix)]
        {
            let _ = depth_max;
            rustix::io::Errno::NAMETOOLONG.into()
        }
        #[cfg(windows)]
        {
            io::Error::other(format!("more than {depth_max} folders deep"))
        }
    }

    pub(super) fn stuck() -> io::Error {
        #[cfg(unix)]
        {
            rustix::io::Errno::IO.into()
        }
        #[cfg(windows)]
        {
            io::Error::other("a folder that can't be emptied")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn temp(label: &str) -> std::path::PathBuf {
        let dir = chimaera_core::test_support::temp_path(format!(
            "chimaera-confined-{label}-{}",
            &chimaera_core::generate_token()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A link to the folder `target` at `at`: a symbolic link on Unix, a
    /// junction (no privilege needed) on Windows.
    fn dir_link(target: &Path, at: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, at).unwrap();
        #[cfg(windows)]
        junction::create(target, at).unwrap();
    }

    #[test]
    fn a_pointer_moves_in_one_step_and_reads_back() {
        let root = temp("pointer");
        let dir = Dir::open(&root).unwrap();
        dir.point("current", ".current-a", "1.0.0").unwrap();
        assert_eq!(dir.read_pointer("current", 64).unwrap(), "1.0.0");
        // A tmp a stop left is replaced, not an error.
        std::fs::write(root.join(".current-b"), "stale").unwrap();
        dir.point("current", ".current-b", "2.0.0").unwrap();
        assert_eq!(dir.read_pointer("current", 64).unwrap(), "2.0.0");
        let mut names: Vec<_> = dir.entries().unwrap().map(Result::unwrap).collect();
        names.sort();
        assert_eq!(names, [OsString::from("current")]);
        // Nothing there; longer than asked; a folder.
        let err = dir.read_pointer("missing", 64).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(dir.read_pointer("current", 3).is_err());
        std::fs::create_dir(root.join("folder")).unwrap();
        let err = dir.read_pointer("folder", 64).unwrap_err();
        assert_ne!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn a_tree_is_removed_beneath_its_folder_and_a_link_as_itself() {
        let root = temp("tree");
        let outside = temp("tree-outside");
        std::fs::write(outside.join("keep"), b"x").unwrap();
        std::fs::create_dir_all(root.join("t/a/b")).unwrap();
        for i in 0..(REMOVE_BATCH + 5) {
            std::fs::write(root.join(format!("t/a/f{i}")), b"x").unwrap();
        }
        dir_link(&outside, &root.join("t/a/b/out"));
        dir_link(&outside, &root.join("link"));
        let dir = Dir::open(&root).unwrap();
        assert_eq!(dir.stat("link").unwrap().kind, Kind::Link);
        assert_eq!(dir.stat("t").unwrap().kind, Kind::Dir);
        assert!(dir.remove_tree("t", 64).unwrap());
        assert!(dir.remove_tree("link", 64).unwrap());
        assert!(!dir.remove_tree("t", 64).unwrap(), "already gone");
        assert!(outside.join("keep").exists(), "a link is removed itself");
        assert_eq!(dir.entries().unwrap().count(), 0);
        // Deeper than allowed: refused, not followed down.
        std::fs::create_dir_all(root.join("deep/d/d/d")).unwrap();
        assert!(dir.remove_tree("deep", 2).is_err());
        assert!(root.join("deep/d/d/d").exists());
        // Nothing is opened through a link.
        assert!(dir.open_dir("link").is_err());
        dir_link(&outside, &root.join("link"));
        assert!(dir.open_dir("link").is_err());
        assert!(dir
            .open_beneath(Path::new("link/keep"), Beneath::Any)
            .is_err());
        assert!(dir.open_file("link").is_err());
        // A refused link is told apart from every other failure: a folder
        // download leaves one out unsaid, and says so for anything else.
        let err = dir
            .open_beneath(Path::new("link"), Beneath::Any)
            .unwrap_err();
        assert!(is_link_refusal(&err), "{err}");
        let err = dir
            .open_beneath(Path::new("missing"), Beneath::Any)
            .unwrap_err();
        assert!(!is_link_refusal(&err), "{err}");
    }

    /// A volume's root names itself with the separator already on
    /// (`\\?\D:\`); a doubled one is an empty part a `\\?\` rename refuses.
    #[cfg(windows)]
    #[test]
    fn a_name_joins_a_volume_root_and_a_folder_with_one_separator() {
        let wide = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(
            join_final(wide(r"\\?\D:\"), &wide("deck.pptx")),
            wide(r"\\?\D:\deck.pptx")
        );
        assert_eq!(
            join_final(wide(r"\\?\D:\folder"), &wide("deck.pptx")),
            wide(r"\\?\D:\folder\deck.pptx")
        );
    }

    /// A canonical path past 260 characters keeps its `\\?\` prefix while a
    /// short one loses it; containment still holds across the two.
    #[cfg(windows)]
    #[test]
    fn a_verbatim_child_is_beneath_its_plain_base() {
        let beneath =
            |child: &str, base: &str| canonical_beneath(Path::new(child), Path::new(base));
        assert!(beneath(r"\\?\C:\work\deep\file", r"C:\work"));
        assert!(beneath(r"\\?\C:\work", r"C:\work"));
        assert!(beneath(r"C:\work\deep", r"\\?\C:\work"));
        assert!(beneath(r"\\?\UNC\srv\share\work\deep", r"\\srv\share\work"));
        assert!(beneath(r"C:\work\deep", r"C:\work"));
        assert!(!beneath(r"\\?\C:\workshop\deep", r"C:\work"));
        assert!(!beneath(r"\\?\D:\work\deep", r"C:\work"));
        assert!(!beneath(r"\\?\UNC\srv\other\work", r"\\srv\share\work"));
        assert!(!beneath(r"C:\elsewhere", r"\\?\C:\work"));
    }

    /// Windows' `DeleteFileW` refuses a read-only file; a tree holding one
    /// (an unpacked package) still goes.
    #[cfg(windows)]
    #[test]
    fn a_tree_holding_a_read_only_file_is_removed() {
        let root = temp("read-only");
        std::fs::create_dir_all(root.join("t/a")).unwrap();
        for file in ["t/a/locked", "t/top"] {
            let path = root.join(file);
            std::fs::write(&path, b"x").unwrap();
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            perms.set_readonly(true);
            std::fs::set_permissions(&path, perms).unwrap();
        }
        let dir = Dir::open(&root).unwrap();
        assert!(dir.remove_tree("t", 64).unwrap());
        assert!(!root.join("t").exists());
    }

    #[test]
    fn a_file_is_made_new_or_truncated_and_never_replaced_unasked() {
        let root = temp("files");
        let dir = Dir::open(&root).unwrap();
        std::io::Write::write_all(
            &mut dir.create_file("a", Create::New, 0o600).unwrap(),
            b"one",
        )
        .unwrap();
        let err = dir.create_file("a", Create::New, 0o600).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        drop(dir.create_file("a", Create::Truncate, 0o600).unwrap());
        assert_eq!(std::fs::read(root.join("a")).unwrap(), b"");
        std::fs::write(root.join("b"), b"two").unwrap();
        assert!(!dir.rename_into("b", "a", false).unwrap());
        assert!(dir.rename_into("b", "a", true).unwrap());
        assert_eq!(std::fs::read(root.join("a")).unwrap(), b"two");
        let mut text = String::new();
        dir.open_file("a")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "two");
        assert_eq!(dir.stat("a").unwrap().kind, Kind::File);
        dir.create_dir("sub", 0o700).unwrap();
        let err = dir.create_dir("sub", 0o700).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        let sub = dir.open_dir("sub").unwrap();
        dir.rename("a", &sub, "moved").unwrap();
        assert!(root.join("sub/moved").is_file());
        sub.remove_file("moved").unwrap();
        // Windows: a folder open as a handle cannot be removed.
        drop(sub);
        dir.remove_dir("sub").unwrap();
        assert_eq!(dir.entries().unwrap().count(), 0);
    }
}
