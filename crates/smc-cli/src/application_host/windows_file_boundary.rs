//! Handle-relative Windows application filesystem boundary.
//!
//! Admit a local drive directory object, then open one component at a time
//! relative to directory handles. Reparse traversal is forbidden, and the
//! opened ancestors are kept alive without FILE_SHARE_DELETE for the duration
//! of each data operation. No absolute-path retry or weaker fallback exists.
use std::ffi::{c_void, OsStr};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Component, Path, Prefix};

const READ_ATTRIBUTES: u32 = 0x80;
const TRAVERSE: u32 = 0x20;
const SYNCHRONIZE: u32 = 0x0010_0000;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const SHARE_READ: u32 = 1;
const SHARE_WRITE: u32 = 2;
const DIRECTORY_FILE: u32 = 1;
const NON_DIRECTORY_FILE: u32 = 0x40;
const SYNCHRONOUS_IO_NONALERT: u32 = 0x20;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const REPARSE_ATTRIBUTE: u32 = 0x400;
const FILE_OPEN: u32 = 1;
const FILE_CREATE: u32 = 2;
const OBJ_CASE_INSENSITIVE: u32 = 0x40;
const OBJ_DONT_REPARSE: u32 = 0x1000;

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}
#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root_directory: *mut c_void,
    object_name: *mut UnicodeString,
    attributes: u32,
    security_descriptor: *mut c_void,
    security_quality_of_service: *mut c_void,
}
#[repr(C)]
struct IoStatusBlock {
    // The first field is a union of NTSTATUS and a pointer.
    status_or_pointer: usize,
    information: usize,
}
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(std::mem::size_of::<UnicodeString>() == 16);
    assert!(std::mem::size_of::<ObjectAttributes>() == 48);
    assert!(std::mem::offset_of!(ObjectAttributes, root_directory) == 8);
    assert!(std::mem::offset_of!(ObjectAttributes, attributes) == 24);
    assert!(std::mem::size_of::<IoStatusBlock>() == 16);
};
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtCreateFile(
        handle: *mut *mut c_void,
        access: u32,
        attributes: *mut ObjectAttributes,
        status: *mut IoStatusBlock,
        allocation_size: *const i64,
        file_attributes: u32,
        share_access: u32,
        disposition: u32,
        options: u32,
        ea_buffer: *const c_void,
        ea_length: u32,
    ) -> i32;
    fn RtlNtStatusToDosError(status: i32) -> u32;
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDriveTypeW(root: *const u16) -> u32;
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// FS-A-07-W: a symlink/reparse traversal denial, distinguishable from the
/// other InvalidInput admission causes (parent traversal, non-local drive,
/// non-directory, invalid component). The message text is unchanged.
#[derive(Debug)]
struct ReparseDenied;
impl std::fmt::Display for ReparseDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("symlink and reparse-point traversal is denied")
    }
}
impl std::error::Error for ReparseDenied {}
fn reparse_denied() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, ReparseDenied)
}
pub(super) fn is_reparse_denial(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|e| e.is::<ReparseDenied>())
}
fn check_object(file: &File, directory: bool) -> io::Result<()> {
    let metadata = file.metadata()?;
    if metadata.file_attributes() & REPARSE_ATTRIBUTE != 0 {
        return Err(reparse_denied());
    }
    if directory && !metadata.is_dir() {
        return Err(invalid("application root or parent is not a directory"));
    }
    Ok(())
}
fn open_component(
    parent: &File,
    name: &OsStr,
    access: u32,
    share: u32,
    disposition: u32,
    options: u32,
) -> io::Result<File> {
    let mut name: Vec<u16> = name.encode_wide().collect();
    // A single literal NT file component only. Never admit an alternate stream,
    // embedded path separator, NUL, or an ambiguous trailing dot/space.
    if name.is_empty()
        || name.iter().any(|x| matches!(*x, 0 | 47 | 58 | 92))
        || matches!(name.last(), Some(32 | 46))
    {
        return Err(invalid("invalid application path component"));
    }
    let length = u16::try_from(
        name.len()
            .checked_mul(2)
            .ok_or_else(|| invalid("path component too long"))?,
    )
    .map_err(|_| invalid("path component too long"))?;
    let mut name = UnicodeString {
        length,
        maximum_length: length,
        buffer: name.as_mut_ptr(),
    };
    let mut attributes = ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        root_directory: parent.as_raw_handle(),
        object_name: &mut name,
        attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        security_descriptor: std::ptr::null_mut(),
        security_quality_of_service: std::ptr::null_mut(),
    };
    let mut handle = std::ptr::null_mut();
    let mut status = IoStatusBlock {
        status_or_pointer: 0,
        information: 0,
    };
    // SAFETY: live parent handle, initialized ABI-compatible structures, and
    // counted UTF-16 name live for the synchronous call. No inheritable handle.
    let result = unsafe {
        NtCreateFile(
            &mut handle,
            access | SYNCHRONIZE,
            &mut attributes,
            &mut status,
            std::ptr::null(),
            0x80,
            share,
            disposition,
            options | SYNCHRONOUS_IO_NONALERT | OPEN_REPARSE_POINT,
            std::ptr::null(),
            0,
        )
    };
    if result < 0 {
        return Err(match result as u32 {
            0xc000_050b => reparse_denied(),
            0xc000_00ba => invalid("application file access requires a regular non-reparse file"),
            // SAFETY: RtlNtStatusToDosError accepts any NTSTATUS value.
            _ => io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(result) } as i32),
        });
    }
    if handle.is_null() || handle as isize == -1 {
        return Err(io::Error::other("NtCreateFile returned no valid handle"));
    }
    // SAFETY: NtCreateFile succeeded and transferred ownership of one handle.
    let file = unsafe { File::from_raw_handle(handle) };
    if result != 0 {
        return Err(io::Error::other(
            "unexpected synchronous NtCreateFile status",
        ));
    }
    check_object(&file, options & DIRECTORY_FILE != 0)?;
    Ok(file)
}
fn open_directory(parent: &File, name: &OsStr) -> io::Result<File> {
    open_component(
        parent,
        name,
        READ_ATTRIBUTES | TRAVERSE,
        SHARE_READ | SHARE_WRITE,
        FILE_OPEN,
        DIRECTORY_FILE,
    )
}

pub(super) struct Root(File);

// Ancestor handles must outlive all reads and writes on the file handle.
// The host keeps the root itself alive throughout the operation.
#[derive(Debug)]
pub(super) struct OpenedFile {
    file: File,
    _parents: Vec<File>,
    _root: File,
}
impl std::ops::Deref for OpenedFile {
    type Target = File;
    fn deref(&self) -> &File {
        &self.file
    }
}
impl Read for OpenedFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}
impl Write for OpenedFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Root {
    pub(super) fn new(path: &Path) -> io::Result<Self> {
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(invalid("application root parent traversal is denied"));
        }
        if matches!(path.components().next(), Some(Component::Prefix(_))) && !path.is_absolute() {
            return Err(invalid("drive-relative application root is denied"));
        }
        let absolute = std::path::absolute(path)?;
        let mut components = absolute.components();
        let drive = match components.next() {
            Some(Component::Prefix(p)) => match p.kind() {
                Prefix::Disk(d) | Prefix::VerbatimDisk(d) => d,
                _ => return Err(invalid("application root requires a local drive path")),
            },
            _ => return Err(invalid("application root requires a local drive path")),
        };
        if components.next() != Some(Component::RootDir) {
            return Err(invalid("application root requires an absolute drive path"));
        }
        let drive_path = format!("{}:\\", char::from(drive));
        let wide: Vec<u16> = drive_path
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: wide is a live NUL-terminated drive-root string.
        let kind = unsafe { GetDriveTypeW(wide.as_ptr()) };
        if !matches!(kind, 2 | 3) {
            return Err(invalid(
                "application root requires a local fixed or removable drive",
            ));
        }
        let mut current = OpenOptions::new()
            .access_mode(READ_ATTRIBUTES | TRAVERSE | SYNCHRONIZE)
            .share_mode(SHARE_READ | SHARE_WRITE)
            .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
            .open(format!("\\\\?\\{drive_path}"))?;
        check_object(&current, true)?;
        let mut ancestors = Vec::new();
        for component in components {
            match component {
                Component::Normal(name) => {
                    let next = open_directory(&current, name)?;
                    ancestors.push(current);
                    current = next;
                }
                Component::CurDir => {}
                _ => return Err(invalid("invalid application root component")),
            }
        }
        Ok(Self(current))
    }
    fn parents<'a>(&self, path: &'a Path) -> io::Result<(Vec<File>, Option<&'a OsStr>)> {
        let mut names = Vec::new();
        for component in path.components() {
            match component {
                Component::Normal(name) => names.push(name),
                Component::CurDir => {}
                _ => {
                    return Err(invalid(
                        "application path must be relative without parent traversal",
                    ))
                }
            }
        }
        let last = names.pop();
        let mut parents = Vec::new();
        for name in names {
            let parent = parents.last().unwrap_or(&self.0);
            parents.push(open_directory(parent, name)?);
        }
        Ok((parents, last))
    }
    pub(super) fn inspect(&self, path: &Path) -> io::Result<()> {
        let (parents, last) = self.parents(path)?;
        if let Some(name) = last {
            open_component(
                parents.last().unwrap_or(&self.0),
                name,
                READ_ATTRIBUTES,
                SHARE_READ | SHARE_WRITE,
                FILE_OPEN,
                0,
            )?;
        }
        Ok(())
    }
    pub(super) fn open(&self, path: &Path, write: bool) -> io::Result<OpenedFile> {
        let root = self.0.try_clone()?;
        let (parents, last) = self.parents(path)?;
        let name = last.ok_or_else(|| {
            invalid("application file access requires a regular non-reparse file")
        })?;
        let parent = parents.last().unwrap_or(&self.0);
        let access = if write { GENERIC_WRITE } else { GENERIC_READ } | READ_ATTRIBUTES;
        let file = match open_component(
            parent,
            name,
            access,
            SHARE_READ,
            FILE_OPEN,
            NON_DIRECTORY_FILE,
        ) {
            Ok(file) => file,
            Err(e) if write && e.kind() == io::ErrorKind::NotFound => {
                // Only a missing leaf permits exclusive creation. Collisions
                // and all other errors propagate, never retry with FILE_OPEN_IF.
                open_component(
                    parent,
                    name,
                    access,
                    SHARE_READ,
                    FILE_CREATE,
                    NON_DIRECTORY_FILE,
                )?
            }
            Err(e) => return Err(e),
        };
        Ok(OpenedFile {
            file,
            _parents: parents,
            _root: root,
        })
    }
}
