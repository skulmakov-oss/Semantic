//! Linux descriptor-relative application path resolution. No path-based fallback.
//!
//! The admitted directory object, not its mutable pathname, is the authority.
//! Kernel resolution confines each lookup to that object and rejects all link
//! traversal and mount crossings. This does not freeze a hostile filesystem's
//! contents or prevent later rename/link operations by another host process.
//!
//! GM-13/C13R support contract: a descriptor pins an object only on a
//! filesystem whose kernel driver binds open files and directories to inodes.
//! Authority is claimed only for the filesystems listed in
//! `OBJECT_STABLE_FILESYSTEMS` (EXT family and tmpfs), under trusted native
//! kernel syscall semantics. The magic number is a selector, not a proof of
//! object stability: it cannot distinguish ext2/ext3/ext4, and it is only as
//! trustworthy as the kernel answering `fstatfs`. Translated syscall layers
//! (PRoot, user-mode emulation) and a hostile host are outside the claim; no
//! detection of them is attempted or implied. Network and translated filesystems (9p/drvfs,
//! NFS, SMB/CIFS, FUSE, overlay, ...) can bind a descriptor to a pathname
//! instead, so a replaced root directory would silently rebind the authority
//! (CR-NEW-01, observed on WSL2 9p). The root's filesystem type is read from
//! the admitted descriptor itself (fstatfs), and RESOLVE_NO_XDEV keeps every
//! later lookup on that same filesystem. Any other type fails closed: the host
//! is still constructed (pure programs need no file authority), but every
//! inspect, read, write and create is denied with an explicit diagnostic.
use std::fs::File;
use std::io;
use std::path::Path;

#[cfg(all(
    target_pointer_width = "64",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod native {
    use super::*;
    use std::ffi::{c_int, c_long, CString};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;

    // Linux UAPI: linux/openat2.h, asm-generic/fcntl.h, architecture fcntl.h
    // and syscall tables. Checked against locked libc 0.2.189. These values
    // are restricted to the two 64-bit Linux native-matrix architectures.
    const SYS_OPENAT2: c_long = 437;
    #[cfg(target_arch = "x86_64")]
    const SYS_FSTATFS: c_long = 138;
    #[cfg(target_arch = "aarch64")]
    const SYS_FSTATFS: c_long = 44;
    const AT_FDCWD: c_int = -100;
    const O_WRONLY: u64 = 1;
    const O_CREAT: u64 = 0x40;
    const O_EXCL: u64 = 0x80;
    const O_NONBLOCK: u64 = 0x800;
    #[cfg(target_arch = "x86_64")]
    const O_DIRECTORY: u64 = 0x10000;
    #[cfg(target_arch = "aarch64")]
    const O_DIRECTORY: u64 = 0x4000;
    const O_CLOEXEC: u64 = 0x80000;
    const O_PATH: u64 = 0x200000;
    const RESOLVE_NO_XDEV: u64 = 0x01;
    const RESOLVE_NO_MAGICLINKS: u64 = 0x02;
    const RESOLVE_NO_SYMLINKS: u64 = 0x04;
    const RESOLVE_BENEATH: u64 = 0x08;
    const NO_LINKS: u64 = RESOLVE_NO_MAGICLINKS | RESOLVE_NO_SYMLINKS;
    const ROOT_RELATIVE: u64 = NO_LINKS | RESOLVE_BENEATH | RESOLVE_NO_XDEV;

    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }
    const _: () = assert!(std::mem::size_of::<OpenHow>() == 24);
    const _: () = assert!(std::mem::align_of::<OpenHow>() == 8);
    const _: () = assert!(std::mem::offset_of!(OpenHow, resolve) == 16);

    // Kernel struct statfs for 64-bit Linux (asm-generic and x86_64 agree):
    // f_type is the first __fsword_t (i64); 120 bytes in total. Matches the
    // locked libc 0.2.189 layout for both gnu and musl on both architectures.
    #[repr(C)]
    struct StatFs {
        f_type: i64,
        rest: [i64; 14],
    }
    const _: () = assert!(std::mem::size_of::<StatFs>() == 120);
    const _: () = assert!(std::mem::offset_of!(StatFs, f_type) == 0);

    unsafe extern "C" {
        fn syscall(number: c_long, ...) -> c_long;
    }

    pub(super) fn filesystem_type(dir: &File) -> io::Result<u64> {
        let mut buffer = StatFs {
            f_type: 0,
            rest: [0; 14],
        };
        // SAFETY: correct Linux 64-bit syscall ABI; the descriptor is live for
        // the call and the buffer is writable storage of the kernel's exact
        // struct statfs size and alignment.
        let result = unsafe { syscall(SYS_FSTATFS, dir.as_raw_fd(), &mut buffer as *mut StatFs) };
        if result < 0 {
            // No fallback: an unreadable filesystem type is an admission error.
            return Err(io::Error::last_os_error());
        }
        // f_type is a 32-bit magic number; mask so that a sign-extended value
        // (e.g. btrfs 0x9123683E) compares equal on every libc ABI.
        Ok((buffer.f_type as u64) & 0xffff_ffff)
    }

    fn open_at(dir: c_int, path: &Path, flags: u64, mode: u64, resolve: u64) -> io::Result<File> {
        let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "application path contains NUL")
        })?;
        let how = OpenHow {
            flags: flags | O_CLOEXEC,
            mode,
            resolve,
        };
        // SAFETY: correct Linux 64-bit syscall ABI; both pointers refer to
        // live initialized storage, the path is NUL terminated, and the
        // version-zero open_how size/layout matches the kernel ABI.
        let result = unsafe {
            syscall(
                SYS_OPENAT2,
                dir,
                path.as_ptr(),
                &how as *const OpenHow,
                std::mem::size_of::<OpenHow>(),
            )
        };
        if result < 0 {
            let error = io::Error::last_os_error();
            return Err(match error.raw_os_error() {
                Some(40) => io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "symlink and reparse-point traversal is denied",
                ),
                Some(18) => io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "application path escapes its root or crosses a mount boundary",
                ),
                // ENOSYS, EINVAL, EPERM, EAGAIN, and all other kernel errors
                // fail closed. No alternate open mechanism or relaxed flags.
                _ => error,
            });
        }
        // SAFETY: a successful openat2 returns a newly owned nonnegative int
        // file descriptor. Transfer that one ownership into File exactly once.
        Ok(unsafe { File::from_raw_fd(result as c_int) })
    }

    pub(super) fn root(path: &Path) -> io::Result<File> {
        open_at(AT_FDCWD, path, O_PATH | O_DIRECTORY, 0, NO_LINKS)
    }

    pub(super) fn inspect(root: &File, path: &Path) -> io::Result<File> {
        open_at(root.as_raw_fd(), path, O_PATH, 0, ROOT_RELATIVE)
    }

    pub(super) fn data(root: &File, path: &Path, write: bool, create: bool) -> io::Result<File> {
        let access = if write { O_WRONLY } else { 0 };
        let creation = if create { O_CREAT | O_EXCL } else { 0 };
        // Never O_TRUNC here: caller admits the resulting handle before data
        // access. NONBLOCK prevents raced-in FIFOs from hanging the open.
        open_at(
            root.as_raw_fd(),
            path,
            access | creation | O_NONBLOCK,
            if create { 0o666 } else { 0 },
            ROOT_RELATIVE,
        )
    }
}

/// Filesystems admitted for Linux file authority. Values are the kernel
/// superblock magic numbers (libc 0.2.189 `EXT4_SUPER_MAGIC`/`TMPFS_MAGIC`).
/// The EXT magic is shared by ext2, ext3 and ext4; only ext4 and tmpfs have
/// execution evidence. xfs, btrfs, f2fs and anything else, including an
/// unknown future filesystem, are denied pending evidence and OWNER decision
/// (ADR-GM13-01).
pub(super) const OBJECT_STABLE_FILESYSTEMS: [(u64, &str); 2] =
    [(0x0000_ef53, "ext2/ext3/ext4"), (0x0102_1994, "tmpfs")];

pub(super) fn is_object_stable_filesystem(f_type: u64) -> bool {
    OBJECT_STABLE_FILESYSTEMS
        .iter()
        .any(|(magic, _)| *magic == f_type & 0xffff_ffff)
}

/// Admission-time classification of the root descriptor's filesystem. An
/// error reading the type is propagated unchanged (admission fails); an
/// unsupported type is recorded and denies every later file operation.
pub(super) fn classify_root_filesystem(f_type: io::Result<u64>) -> io::Result<Option<u64>> {
    let f_type = f_type?;
    Ok((!is_object_stable_filesystem(f_type)).then_some(f_type & 0xffff_ffff))
}

/// Test oracle: the raw filesystem type of an arbitrary directory descriptor.
#[cfg(all(
    test,
    target_pointer_width = "64",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
pub(super) fn filesystem_type_of(dir: &File) -> io::Result<u64> {
    native::filesystem_type(dir)
}

pub(super) fn unsupported_filesystem_error(f_type: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!(
            "application root filesystem type {f_type:#010x} does not provide \
             object-stable descriptors; Linux file authority is unavailable for this root"
        ),
    )
}

pub(super) struct Root {
    /// The admitted directory descriptor, or the unsupported filesystem type.
    /// On an unsupported filesystem the descriptor is released at admission:
    /// every file operation is denied anyway, and on 9p a held directory
    /// descriptor makes the renamed directory's own path alias the
    /// replacement for every reader on the machine (C13R-9P-ALIAS).
    dir: Result<File, u64>,
}

impl Root {
    fn admitted(dir: File, f_type: io::Result<u64>) -> io::Result<Self> {
        let dir = match classify_root_filesystem(f_type)? {
            None => Ok(dir),
            Some(unsupported) => {
                drop(dir);
                Err(unsupported)
            }
        };
        Ok(Self { dir })
    }

    fn object_stable_dir(&self) -> io::Result<&File> {
        self.dir
            .as_ref()
            .map_err(|f_type| unsupported_filesystem_error(*f_type))
    }

    #[cfg(test)]
    pub(super) fn with_filesystem_type_for_test(dir: File, f_type: u64) -> Self {
        Self::admitted(dir, Ok(f_type)).expect("classified")
    }

    #[cfg(test)]
    pub(super) fn holds_descriptor(&self) -> bool {
        self.dir.is_ok()
    }

    #[cfg(all(
        target_pointer_width = "64",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    pub(super) fn new(path: &Path) -> io::Result<Self> {
        let dir = native::root(path)?;
        let f_type = native::filesystem_type(&dir);
        Self::admitted(dir, f_type)
    }

    #[cfg(not(all(
        target_pointer_width = "64",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    pub(super) fn new(_path: &Path) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "application root has no qualified Linux openat2 ABI on this target",
        ))
    }

    #[cfg(all(
        target_pointer_width = "64",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    pub(super) fn inspect(&self, path: &Path) -> io::Result<File> {
        native::inspect(self.object_stable_dir()?, path)
    }

    #[cfg(not(all(
        target_pointer_width = "64",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    pub(super) fn inspect(&self, _path: &Path) -> io::Result<File> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported Linux ABI",
        ))
    }

    #[cfg(all(
        target_pointer_width = "64",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    pub(super) fn open(&self, path: &Path, write: bool, create: bool) -> io::Result<File> {
        native::data(self.object_stable_dir()?, path, write, create)
    }

    #[cfg(not(all(
        target_pointer_width = "64",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    pub(super) fn open(&self, _path: &Path, _write: bool, _create: bool) -> io::Result<File> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported Linux ABI",
        ))
    }
}
