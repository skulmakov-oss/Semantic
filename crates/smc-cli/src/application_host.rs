use prom_abi::{AbiError, AbiFailureKind, ApplicationHostAbi, HostCallId};
use prom_cap::required_capability_for_call;
#[cfg(not(any(target_os = "linux", windows)))]
use std::fs::OpenOptions;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

#[cfg(target_os = "linux")]
mod linux_file_boundary;
#[cfg(windows)]
mod windows_file_boundary;

pub(crate) const APPLICATION_AUDIT_SCHEMA: &str = "semantic.foundation.application.audit/0.1";
const MAX_APPLICATION_TEXT_BYTES: usize = 16 * 1024 * 1024;
const MAX_APPLICATION_PATH_BYTES: usize = 4096;

/// Every physical stderr line written on behalf of the application carries this
/// prefix. Trusted audit lines (rendered separately by the CLI, see
/// `ApplicationAuditRecord::render`) always start with `schema=` and never with
/// this prefix, so a payload that embeds literal audit-schema-looking text still
/// renders as unambiguously application-controlled, and cannot concatenate onto
/// a following trusted line since every framed line is newline-terminated here
/// regardless of whether the application's own text was.
const APPLICATION_STDERR_LINE_PREFIX: &str = "application| ";

fn write_framed_application_stderr<W: Write>(writer: &mut W, text: &str) -> io::Result<()> {
    for line in text.lines() {
        writer.write_all(APPLICATION_STDERR_LINE_PREFIX.as_bytes())?;
        writer.write_all(line.as_bytes())?;
        writer.write_all(b"\n")?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApplicationAuditRecord {
    sequence: u64,
    call: HostCallId,
    byte_len: usize,
    path_hash: Option<u64>,
    payload_hash: Option<u64>,
    allowed: bool,
}

impl ApplicationAuditRecord {
    pub(crate) fn render(&self) -> String {
        format!(
            "schema={} seq={} capability={} decision={} bytes={} path_hash={} payload_hash={}",
            APPLICATION_AUDIT_SCHEMA,
            self.sequence,
            required_capability_for_call(self.call).id(),
            if self.allowed { "allow" } else { "deny" },
            self.byte_len,
            display_hash(self.path_hash),
            display_hash(self.payload_hash),
        )
    }
}

fn display_hash(value: Option<u64>) -> String {
    value
        .map(|value| format!("{value:016x}"))
        .unwrap_or_else(|| "-".to_string())
}

pub(crate) struct CliApplicationHost {
    #[cfg(not(any(target_os = "linux", windows)))]
    root: PathBuf,
    #[cfg(target_os = "linux")]
    root: linux_file_boundary::Root,
    #[cfg(windows)]
    root: windows_file_boundary::Root,
    args: Vec<String>,
    duration_millis: Option<u32>,
    stdin: Option<String>,
    observed: bool,
    audit: Vec<ApplicationAuditRecord>,
}

impl CliApplicationHost {
    pub(crate) fn new(
        root: &Path,
        args: Vec<String>,
        duration_millis: Option<u32>,
    ) -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        let root = linux_file_boundary::Root::new(root).map_err(|error| {
            // FS-A-07: only link denials (InvalidInput) carry the traversal
            // wording; a missing root or an unreadable filesystem type is
            // reported as itself.
            if error.kind() == io::ErrorKind::InvalidInput {
                format!("failed to admit application root (symlink or reparse point traversal denied): {error}")
            } else {
                format!("failed to admit application root: {error}")
            }
        })?;
        #[cfg(windows)]
        let root = windows_file_boundary::Root::new(root).map_err(|error| {
            // FS-A-07-W: only a reparse/symlink denial carries the traversal
            // wording; a missing root, a non-local drive or a non-directory is
            // reported as itself.
            if windows_file_boundary::is_reparse_denial(&error) {
                format!("failed to admit application root (symlink or reparse point traversal denied): {error}")
            } else {
                format!("failed to admit application root: {error}")
            }
        })?;
        #[cfg(not(any(target_os = "linux", windows)))]
        let root = {
            let root_metadata = fs::symlink_metadata(root)
                .map_err(|error| format!("failed to inspect application root: {error}"))?;
            if is_reparse_point(&root_metadata) {
                return Err("application root must not be a symlink or reparse point".to_string());
            }
            let root = root
                .canonicalize()
                .map_err(|error| format!("failed to resolve application root: {error}"))?;
            if !root.is_dir() {
                return Err(format!(
                    "application root '{}' is not a directory",
                    root.display()
                ));
            }
            root
        };
        Ok(Self {
            root,
            args,
            duration_millis,
            stdin: None,
            observed: false,
            audit: Vec::new(),
        })
    }

    pub(crate) fn audit(&self) -> &[ApplicationAuditRecord] {
        &self.audit
    }

    pub(crate) fn record_denied(&mut self, call: HostCallId) {
        let sequence = self.audit.len() as u64;
        self.audit.push(ApplicationAuditRecord {
            sequence,
            call,
            byte_len: 0,
            path_hash: None,
            payload_hash: None,
            allowed: false,
        });
    }

    fn error(
        &self,
        call: HostCallId,
        kind: AbiFailureKind,
        message: impl Into<String>,
    ) -> AbiError {
        AbiError::new(call, kind, message)
    }

    fn record(
        &mut self,
        call: HostCallId,
        byte_len: usize,
        path_hash: Option<u64>,
        payload_hash: Option<u64>,
    ) {
        let sequence = self.audit.len() as u64;
        self.audit.push(ApplicationAuditRecord {
            sequence,
            call,
            byte_len,
            path_hash,
            payload_hash,
            allowed: true,
        });
    }

    fn mark_observation(&mut self) {
        self.observed = true;
    }

    fn require_observation(&self, call: HostCallId) -> Result<(), AbiError> {
        if self.observed {
            Ok(())
        } else {
            Err(self.error(
                call,
                AbiFailureKind::InvalidInput,
                "application writes require a preceding captured observation",
            ))
        }
    }

    fn relative_path(&self, call: HostCallId, raw: &str) -> Result<PathBuf, AbiError> {
        if raw.is_empty() {
            return Err(self.error(call, AbiFailureKind::InvalidInput, "path must not be empty"));
        }
        if raw.len() > MAX_APPLICATION_PATH_BYTES {
            return Err(self.error(
                call,
                AbiFailureKind::InvalidInput,
                "path exceeds the application boundary limit",
            ));
        }
        let path = Path::new(raw);
        #[cfg(windows)]
        if raw.contains(':') {
            return Err(self.error(
                call,
                AbiFailureKind::InvalidInput,
                "alternate data streams and path prefixes are denied",
            ));
        }
        if path.is_absolute()
            || path.components().any(|component| {
                matches!(
                    component,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(self.error(
                call,
                AbiFailureKind::InvalidInput,
                "path must be relative and must not contain parent traversal",
            ));
        }
        Ok(path.to_path_buf())
    }

    fn ensure_text_limit(&self, call: HostCallId, byte_len: usize) -> Result<(), AbiError> {
        if byte_len <= MAX_APPLICATION_TEXT_BYTES {
            Ok(())
        } else {
            Err(self.error(
                call,
                AbiFailureKind::InvalidInput,
                "text exceeds the application boundary limit",
            ))
        }
    }

    fn read_bounded_text<R: Read>(&self, call: HostCallId, reader: R) -> Result<String, AbiError> {
        let mut bytes = Vec::new();
        reader
            .take((MAX_APPLICATION_TEXT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| self.error(call, AbiFailureKind::HostFault, error.to_string()))?;
        self.ensure_text_limit(call, bytes.len())?;
        String::from_utf8(bytes).map_err(|_| {
            self.error(
                call,
                AbiFailureKind::InvalidInput,
                "application text must be valid UTF-8",
            )
        })
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn reject_reparse_components(&self, call: HostCallId, relative: &Path) -> Result<(), AbiError> {
        let mut current = self.root.clone();
        for component in relative.components() {
            if let Component::Normal(segment) = component {
                current.push(segment);
                match fs::symlink_metadata(&current) {
                    Ok(metadata) if is_reparse_point(&metadata) => {
                        return Err(self.error(
                            call,
                            AbiFailureKind::InvalidInput,
                            "symlink and reparse-point traversal is denied",
                        ));
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                    Err(error) => {
                        return Err(self.error(call, AbiFailureKind::HostFault, error.to_string()));
                    }
                }
            }
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn existing_path(&self, call: HostCallId, raw: &str) -> Result<PathBuf, AbiError> {
        let relative = self.relative_path(call, raw)?;
        self.reject_reparse_components(call, &relative)?;
        let resolved = self
            .root
            .join(&relative)
            .canonicalize()
            .map_err(|error| self.error(call, AbiFailureKind::HostFault, error.to_string()))?;
        if !resolved.starts_with(&self.root) {
            return Err(self.error(
                call,
                AbiFailureKind::InvalidInput,
                "resolved path escapes the application root",
            ));
        }
        // Do not open the canonicalized name: that would discard the original
        // final component, which the native open must reject if it is a link.
        Ok(self.root.join(relative))
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn write_path(&self, call: HostCallId, raw: &str) -> Result<PathBuf, AbiError> {
        let relative = self.relative_path(call, raw)?;
        self.reject_reparse_components(call, &relative)?;
        let target = self.root.join(&relative);
        let parent = target.parent().ok_or_else(|| {
            self.error(
                call,
                AbiFailureKind::InvalidInput,
                "output path has no parent",
            )
        })?;
        let resolved_parent = parent
            .canonicalize()
            .map_err(|error| self.error(call, AbiFailureKind::HostFault, error.to_string()))?;
        if !resolved_parent.starts_with(&self.root) {
            return Err(self.error(
                call,
                AbiFailureKind::InvalidInput,
                "resolved output parent escapes the application root",
            ));
        }
        target.file_name().ok_or_else(|| {
            self.error(
                call,
                AbiFailureKind::InvalidInput,
                "output path has no file name",
            )
        })?;
        Ok(target)
    }

    /// Reject special files before opening. The authoritative file-type and
    /// link-count check is repeated on the opened handle, not on this name.
    #[cfg(not(any(target_os = "linux", windows)))]
    fn check_regular_path(&self, call: HostCallId, path: &Path) -> Result<(), AbiError> {
        let metadata = fs::symlink_metadata(path)
            .map_err(|error| self.error(call, AbiFailureKind::HostFault, error.to_string()))?;
        self.check_regular_metadata(call, &metadata)
    }

    fn check_regular_metadata(
        &self,
        call: HostCallId,
        metadata: &fs::Metadata,
    ) -> Result<(), AbiError> {
        if is_reparse_point(metadata) || !metadata.is_file() {
            return Err(self.error(
                call,
                AbiFailureKind::InvalidInput,
                "application file access requires a regular non-reparse file",
            ));
        }
        Ok(())
    }

    fn validate_open_file(&self, call: HostCallId, file: &File) -> Result<(), AbiError> {
        let metadata = file
            .metadata()
            .map_err(|error| self.error(call, AbiFailureKind::HostFault, error.to_string()))?;
        self.check_regular_metadata(call, &metadata)?;
        let links = file_link_count(file, &metadata)
            .map_err(|error| self.error(call, AbiFailureKind::HostFault, error.to_string()))?;
        if links != 1 {
            return Err(self.error(
                call,
                AbiFailureKind::InvalidInput,
                "application file access requires exactly one hard link",
            ));
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn open_application_file(
        &self,
        call: HostCallId,
        raw: &str,
        write: bool,
    ) -> Result<File, AbiError> {
        let path = if write {
            self.write_path(call, raw)?
        } else {
            self.existing_path(call, raw)?
        };
        let path = path.as_path();
        let mut options = OpenOptions::new();
        if write {
            // Existing files MUST NOT be truncated until the very same open
            // handle has passed the type and link-count checks. For absent
            // files, exclusive creation prevents replacing a raced-in target.
            options.write(true);
            match fs::symlink_metadata(path) {
                Ok(metadata) => self.check_regular_metadata(call, &metadata)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    options.create_new(true);
                }
                Err(error) => {
                    return Err(self.error(call, AbiFailureKind::HostFault, error.to_string()));
                }
            }
        } else {
            self.check_regular_path(call, path)?;
            options.read(true);
        }
        configure_application_open(&mut options)
            .map_err(|error| self.error(call, AbiFailureKind::HostFault, error.to_string()))?;
        let file = options
            .open(path)
            .map_err(|error| self.error(call, AbiFailureKind::HostFault, error.to_string()))?;
        self.validate_open_file(call, &file)?;
        Ok(file)
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn inspect_application_path(&self, raw: &str) -> Result<bool, AbiError> {
        let call = HostCallId::PathInspect;
        let relative = self.relative_path(call, raw)?;
        self.reject_reparse_components(call, &relative)?;
        self.root
            .join(relative)
            .try_exists()
            .map_err(|error| self.error(call, AbiFailureKind::HostFault, error.to_string()))
    }

    #[cfg(any(target_os = "linux", windows))]
    fn native_path_error(&self, call: HostCallId, error: io::Error) -> AbiError {
        let kind = if error.kind() == io::ErrorKind::InvalidInput {
            AbiFailureKind::InvalidInput
        } else {
            AbiFailureKind::HostFault
        };
        self.error(call, kind, error.to_string())
    }

    #[cfg(windows)]
    fn inspect_application_path(&self, raw: &str) -> Result<bool, AbiError> {
        let call = HostCallId::PathInspect;
        let relative = self.relative_path(call, raw)?;
        match self.root.inspect(&relative) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(self.native_path_error(call, error)),
        }
    }

    #[cfg(windows)]
    fn open_application_file(
        &self,
        call: HostCallId,
        raw: &str,
        write: bool,
    ) -> Result<windows_file_boundary::OpenedFile, AbiError> {
        let relative = self.relative_path(call, raw)?;
        let file = self
            .root
            .open(&relative, write)
            .map_err(|error| self.native_path_error(call, error))?;
        self.validate_open_file(call, &file)?;
        Ok(file)
    }

    #[cfg(target_os = "linux")]
    fn inspect_application_path(&self, raw: &str) -> Result<bool, AbiError> {
        let call = HostCallId::PathInspect;
        let relative = self.relative_path(call, raw)?;
        match self.root.inspect(&relative) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(self.native_path_error(call, error)),
        }
    }

    #[cfg(target_os = "linux")]
    fn open_existing_linux_file(
        &self,
        call: HostCallId,
        relative: &Path,
        observed: &File,
        write: bool,
    ) -> Result<File, AbiError> {
        use std::os::unix::fs::MetadataExt;
        let expected = observed
            .metadata()
            .map_err(|e| self.native_path_error(call, e))?;
        self.check_regular_metadata(call, &expected)?;
        let file = self
            .root
            .open(relative, write, false)
            .map_err(|e| self.native_path_error(call, e))?;
        self.validate_open_file(call, &file)?;
        let actual = file
            .metadata()
            .map_err(|e| self.native_path_error(call, e))?;
        // The O_PATH descriptor keeps the original inode alive until this
        // comparison. Do not access a different object substituted between
        // observation and data open, even when both are within the root.
        if (expected.dev(), expected.ino()) != (actual.dev(), actual.ino()) {
            return Err(self.error(
                call,
                AbiFailureKind::InvalidInput,
                "application file identity changed during open",
            ));
        }
        Ok(file)
    }

    #[cfg(target_os = "linux")]
    fn open_application_file(
        &self,
        call: HostCallId,
        raw: &str,
        write: bool,
    ) -> Result<File, AbiError> {
        let relative = self.relative_path(call, raw)?;
        match self.root.inspect(&relative) {
            Ok(observed) => self.open_existing_linux_file(call, &relative, &observed, write),
            Err(error) if write && error.kind() == io::ErrorKind::NotFound => {
                // Exclusive creation; the kernel resolves the entire relative
                // path below the pinned root. EEXIST is a denial, not a retry.
                let file = self
                    .root
                    .open(&relative, true, true)
                    .map_err(|e| self.native_path_error(call, e))?;
                self.validate_open_file(call, &file)?;
                Ok(file)
            }
            Err(error) => Err(self.native_path_error(call, error)),
        }
    }
}

impl ApplicationHostAbi for CliApplicationHost {
    fn args_read(&mut self, index: u32) -> Result<String, AbiError> {
        let value = self.args.get(index as usize).ok_or_else(|| {
            self.error(
                HostCallId::ArgsRead,
                AbiFailureKind::InvalidInput,
                format!("application argument {index} is unavailable"),
            )
        })?;
        self.ensure_text_limit(HostCallId::ArgsRead, value.len())?;
        let value = value.clone();
        self.mark_observation();
        self.record(
            HostCallId::ArgsRead,
            value.len(),
            None,
            Some(stable_hash(value.as_bytes())),
        );
        Ok(value)
    }

    fn stdin_read_text(&mut self) -> Result<String, AbiError> {
        if self.stdin.is_none() {
            let value = self.read_bounded_text(HostCallId::StdinReadText, io::stdin())?;
            self.stdin = Some(value);
        }
        let value = self.stdin.clone().unwrap_or_default();
        self.mark_observation();
        self.record(
            HostCallId::StdinReadText,
            value.len(),
            None,
            Some(stable_hash(value.as_bytes())),
        );
        Ok(value)
    }

    fn stdout_write(&mut self, text: &str) -> Result<(), AbiError> {
        self.require_observation(HostCallId::StdoutWrite)?;
        self.ensure_text_limit(HostCallId::StdoutWrite, text.len())?;
        io::stdout().write_all(text.as_bytes()).map_err(|error| {
            self.error(
                HostCallId::StdoutWrite,
                AbiFailureKind::HostFault,
                error.to_string(),
            )
        })?;
        self.record(
            HostCallId::StdoutWrite,
            text.len(),
            None,
            Some(stable_hash(text.as_bytes())),
        );
        Ok(())
    }

    fn stderr_write(&mut self, text: &str) -> Result<(), AbiError> {
        self.require_observation(HostCallId::StderrWrite)?;
        self.ensure_text_limit(HostCallId::StderrWrite, text.len())?;
        write_framed_application_stderr(&mut io::stderr(), text).map_err(|error| {
            self.error(
                HostCallId::StderrWrite,
                AbiFailureKind::HostFault,
                error.to_string(),
            )
        })?;
        self.record(
            HostCallId::StderrWrite,
            text.len(),
            None,
            Some(stable_hash(text.as_bytes())),
        );
        Ok(())
    }

    fn path_inspect(&mut self, path: &str) -> Result<bool, AbiError> {
        let exists = self.inspect_application_path(path)?;
        self.mark_observation();
        self.record(
            HostCallId::PathInspect,
            1,
            Some(stable_hash(path.as_bytes())),
            Some(stable_hash(&[u8::from(exists)])),
        );
        Ok(exists)
    }

    fn fs_read_text(&mut self, path: &str) -> Result<String, AbiError> {
        let file = self.open_application_file(HostCallId::FsRead, path, false)?;
        let value = self.read_bounded_text(HostCallId::FsRead, file)?;
        self.mark_observation();
        self.record(
            HostCallId::FsRead,
            value.len(),
            Some(stable_hash(path.as_bytes())),
            Some(stable_hash(value.as_bytes())),
        );
        Ok(value)
    }

    fn fs_write_text(&mut self, path: &str, text: &str) -> Result<(), AbiError> {
        self.require_observation(HostCallId::FsWrite)?;
        self.ensure_text_limit(HostCallId::FsWrite, text.len())?;
        let mut file = self.open_application_file(HostCallId::FsWrite, path, true)?;
        file.set_len(0)
            .and_then(|()| file.write_all(text.as_bytes()))
            .map_err(|error| {
                self.error(
                    HostCallId::FsWrite,
                    AbiFailureKind::HostFault,
                    error.to_string(),
                )
            })?;
        self.record(
            HostCallId::FsWrite,
            text.len(),
            Some(stable_hash(path.as_bytes())),
            Some(stable_hash(text.as_bytes())),
        );
        Ok(())
    }

    fn time_duration_millis(&mut self) -> Result<u32, AbiError> {
        let value = self.duration_millis.ok_or_else(|| {
            self.error(
                HostCallId::TimeDuration,
                AbiFailureKind::Unavailable,
                "time.duration requires an explicit --duration-ms input",
            )
        })?;
        self.mark_observation();
        self.record(
            HostCallId::TimeDuration,
            core::mem::size_of::<u32>(),
            None,
            Some(stable_hash(&value.to_le_bytes())),
        );
        Ok(value)
    }
}

fn stable_hash(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(windows)]
fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

// Native open flags from the OS ABI (Linux UAPI fcntl, Darwin fcntl,
// Windows CreateFile). The repository's native matrix is Linux x86_64 /
// aarch64, macOS aarch64, and Windows x86_64. Unknown Unix ABIs must not
// silently substitute a follow-links open.
#[cfg(target_os = "macos")]
fn configure_application_open(options: &mut OpenOptions) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    const O_NOFOLLOW: i32 = 0x100;
    const O_NONBLOCK: i32 = 0x4;
    options.custom_flags(O_NOFOLLOW | O_NONBLOCK);
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn configure_application_open(_options: &mut OpenOptions) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "application file access has no qualified native open for this target",
    ))
}

#[cfg(unix)]
fn file_link_count(_file: &File, metadata: &fs::Metadata) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(metadata.nlink())
}

#[cfg(windows)]
fn file_link_count(file: &File, _metadata: &fs::Metadata) -> io::Result<u64> {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    // BY_HANDLE_FILE_INFORMATION, matching the Win32 SDK layout. FILETIME
    // is two DWORDs. The stable standard library does not expose nNumberOfLinks.
    #[repr(C)]
    struct FileInformation {
        attributes: u32,
        creation_time: [u32; 2],
        last_access_time: [u32; 2],
        last_write_time: [u32; 2],
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }
    const _: () = assert!(std::mem::size_of::<FileInformation>() == 52);
    const _: () = assert!(std::mem::align_of::<FileInformation>() == 4);
    const _: () = assert!(std::mem::offset_of!(FileInformation, number_of_links) == 40);

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(handle: *mut c_void, info: *mut FileInformation) -> i32;
        fn GetFileType(handle: *mut c_void) -> u32;
    }
    const FILE_TYPE_DISK: u32 = 1;
    let handle = file.as_raw_handle();
    // SAFETY: `file` owns a live Win32 handle for this entire operation.
    if unsafe { GetFileType(handle) } != FILE_TYPE_DISK {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "application file access requires a disk file",
        ));
    }
    let mut info = std::mem::MaybeUninit::<FileInformation>::uninit();
    // SAFETY: live handle, writable correctly aligned buffer with the documented
    // Win32 layout. Read the buffer only after a successful API result.
    if unsafe { GetFileInformationByHandle(handle, info.as_mut_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful GetFileInformationByHandle initialized the structure.
    Ok(u64::from(unsafe { info.assume_init() }.number_of_links))
}

#[cfg(not(any(unix, windows)))]
fn file_link_count(_file: &File, _metadata: &fs::Metadata) -> io::Result<u64> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "application file link count is unavailable on this target",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "linux", windows))]
    struct RootFixture(PathBuf);

    #[cfg(any(target_os = "linux", windows))]
    impl RootFixture {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "semantic-root-handle-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("clock")
                    .as_nanos(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir(&path).expect("private unique test directory");
            Self(path)
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    impl Drop for RootFixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).expect("remove owned test fixture");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_root_replacement_cannot_rebind_admitted_authority() {
        let fixture = RootFixture::new();
        let root = fixture.0.join("root");
        let admitted = fixture.0.join("admitted");
        fs::create_dir(&root).expect("original root");
        fs::write(root.join("value"), "admitted").expect("original value");
        let supported = required_linux_file_authority(&root);
        let mut host = CliApplicationHost::new(&root, Vec::new(), Some(0)).expect("host");
        fs::rename(&root, &admitted).expect("relocate admitted directory");
        fs::create_dir(&root).expect("replacement directory");
        fs::write(root.join("value"), "replacement").expect("replacement value");
        fs::write(root.join("only-replacement"), "outside").expect("outside marker");
        if supported {
            assert!(host.root.holds_descriptor());
            assert_eq!(host.fs_read_text("value").expect("read"), "admitted");
            assert!(!host.path_inspect("only-replacement").expect("inspect"));
            host.fs_write_text("value", "updated")
                .expect("write admitted file");
            host.fs_write_text("new", "created")
                .expect("create admitted file");
            assert_eq!(fs::read(admitted.join("value")).expect("value"), b"updated");
            assert_eq!(fs::read(admitted.join("new")).expect("new"), b"created");
        } else {
            // FS-A-08: an unsupported filesystem must deny every route
            // explicitly; nothing in either directory may change. The path
            // reads below are also the C13R-9P-ALIAS check: with a retained
            // root descriptor, 9p serves "replacement" for admitted/value.
            assert!(!host.root.holds_descriptor());
            host.time_duration_millis().expect("observation");
            assert_unsupported_filesystem_denial("read", host.fs_read_text("value").map(|_| ()));
            assert_unsupported_filesystem_denial(
                "inspect",
                host.path_inspect("only-replacement").map(|_| ()),
            );
            assert_unsupported_filesystem_denial("write", host.fs_write_text("value", "updated"));
            assert_unsupported_filesystem_denial("create", host.fs_write_text("new", "created"));
            assert_eq!(
                fs::read(admitted.join("value")).expect("value"),
                b"admitted"
            );
            assert_eq!(directory_names(&admitted), ["value"]);
            assert_eq!(directory_names(&root), ["only-replacement", "value"]);
            assert_eq!(
                fs::read(root.join("only-replacement")).expect("marker"),
                b"outside"
            );
        }
        assert_eq!(
            fs::read(root.join("value")).expect("outside"),
            b"replacement"
        );
        assert!(!root.join("new").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_nested_link_never_grants_content_or_name_authority() {
        use std::os::unix::fs::symlink;
        let fixture = RootFixture::new();
        let root = fixture.0.join("root");
        let outside = fixture.0.join("outside");
        fs::create_dir(&root).expect("root");
        fs::create_dir(&outside).expect("outside");
        fs::write(outside.join("value"), "sentinel").expect("outside value");
        symlink(&outside, root.join("nested")).expect("symlink");
        let mut host = CliApplicationHost::new(&root, Vec::new(), Some(0)).expect("host");
        host.time_duration_millis().expect("observation");
        assert!(host.path_inspect("nested/value").is_err());
        assert!(host.fs_read_text("nested/value").is_err());
        assert!(host.fs_write_text("nested/value", "wrong").is_err());
        assert!(host.fs_write_text("nested/new", "wrong").is_err());
        assert_eq!(
            fs::read(outside.join("value")).expect("sentinel"),
            b"sentinel"
        );
        assert!(!outside.join("new").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_replaced_file_between_inspection_and_data_open_is_denied() {
        let fixture = RootFixture::new();
        let root = fixture.0.join("root");
        fs::create_dir(&root).expect("root");
        fs::write(root.join("value"), "original").expect("original file");
        let supported = required_linux_file_authority(&root);
        let host = CliApplicationHost::new(&root, Vec::new(), None).expect("host");
        let relative = Path::new("value");
        if !supported {
            // FS-A-08: no object identity can be captured on an unsupported
            // filesystem; inspection and both data opens are denied.
            let error = host
                .root
                .inspect(relative)
                .expect_err("unsupported filesystem must deny inspection");
            assert_eq!(error.kind(), io::ErrorKind::Unsupported);
            fs::rename(root.join("value"), root.join("old")).expect("relocate original");
            fs::write(root.join("value"), "replacement").expect("replacement file");
            for (call, write) in [(HostCallId::FsRead, false), (HostCallId::FsWrite, true)] {
                assert_unsupported_filesystem_denial(
                    "data open",
                    host.open_application_file(call, "value", write).map(|_| ()),
                );
            }
            assert_eq!(directory_names(&root), ["old", "value"]);
        } else {
            let observed = host
                .root
                .inspect(relative)
                .expect("capture object identity");
            fs::rename(root.join("value"), root.join("old")).expect("relocate original");
            fs::write(root.join("value"), "replacement").expect("replacement file");
            for (call, write) in [(HostCallId::FsRead, false), (HostCallId::FsWrite, true)] {
                let error = host
                    .open_existing_linux_file(call, relative, &observed, write)
                    .expect_err("different inode must not be admitted");
                assert_eq!(error.kind, AbiFailureKind::InvalidInput);
                assert!(error.to_string().contains("file identity changed"));
            }
        }
        assert_eq!(
            fs::read(root.join("value")).expect("replacement"),
            b"replacement"
        );
        assert_eq!(fs::read(root.join("old")).expect("original"), b"original");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_root_ancestor_symlink_is_denied_at_admission() {
        use std::os::unix::fs::symlink;
        let fixture = RootFixture::new();
        let real = fixture.0.join("real");
        fs::create_dir_all(real.join("root")).expect("root");
        let alias = fixture.0.join("alias");
        symlink(real, &alias).expect("ancestor symlink");
        assert!(CliApplicationHost::new(&alias.join("root"), Vec::new(), None).is_err());
    }

    /// FS-A-08 independent oracle: whether the C13R contract requires Linux
    /// file authority for `path`. It reads the filesystem *name* the kernel
    /// reports in /proc/self/mountinfo for the longest mount point containing
    /// the path and compares it with the support set written here from the
    /// contract (EXT family, tmpfs). It deliberately uses neither fstatfs nor
    /// the implementation's allowlist; where the implementation's own
    /// classification is available it must agree, otherwise the test fails.
    #[cfg(target_os = "linux")]
    fn required_linux_file_authority(path: &Path) -> bool {
        use std::os::unix::ffi::OsStrExt;
        fn unescape(field: &str) -> PathBuf {
            let bytes = field.as_bytes();
            let mut out = Vec::with_capacity(bytes.len());
            let mut index = 0;
            while index < bytes.len() {
                if bytes[index] == b'\\' && index + 3 < bytes.len() {
                    let octal = std::str::from_utf8(&bytes[index + 1..index + 4]).expect("octal");
                    out.push(u8::from_str_radix(octal, 8).expect("mountinfo escape"));
                    index += 4;
                } else {
                    out.push(bytes[index]);
                    index += 1;
                }
            }
            PathBuf::from(std::ffi::OsStr::from_bytes(&out))
        }
        let canonical = path.canonicalize().expect("canonical fixture path");
        let mountinfo = fs::read_to_string("/proc/self/mountinfo").expect("mountinfo");
        let mut best: Option<(usize, String)> = None;
        for line in mountinfo.lines() {
            let fields: Vec<&str> = line.split(' ').collect();
            let separator = fields
                .iter()
                .position(|field| *field == "-")
                .expect("mountinfo separator");
            let mount_point = unescape(fields[4]);
            let length = mount_point.as_os_str().len();
            // Later entries shadow earlier ones on the same mount point.
            if canonical.starts_with(&mount_point)
                && best.as_ref().is_none_or(|(best, _)| length >= *best)
            {
                best = Some((length, fields[separator + 1].to_string()));
            }
        }
        let (_, fstype) = best.expect("fixture path lies on a listed mount");
        let required = matches!(fstype.as_str(), "ext2" | "ext3" | "ext4" | "tmpfs");
        #[cfg(all(
            target_pointer_width = "64",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        {
            use linux_file_boundary::{filesystem_type_of, is_object_stable_filesystem};
            let f_type =
                filesystem_type_of(&File::open(path).expect("directory")).expect("fstatfs");
            assert_eq!(
                is_object_stable_filesystem(f_type),
                required,
                "implementation classification {f_type:#010x} disagrees with contract for {fstype}"
            );
        }
        required
    }

    #[cfg(target_os = "linux")]
    fn assert_unsupported_filesystem_denial(label: &str, outcome: Result<(), AbiError>) {
        let error = outcome.expect_err(label);
        assert_eq!(error.kind, AbiFailureKind::HostFault, "{label}");
        let message = error.to_string();
        assert!(message.contains("object-stable"), "{label}: {message}");
    }

    #[cfg(target_os = "linux")]
    fn directory_names(path: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(path)
            .expect("list fixture directory")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_admission_error_names_its_real_cause() {
        let fixture = RootFixture::new();
        let error = match CliApplicationHost::new(&fixture.0.join("absent"), Vec::new(), None) {
            Ok(_) => panic!("absent root must not be admitted"),
            Err(error) => error,
        };
        assert!(
            error.starts_with("failed to admit application root: "),
            "{error}"
        );
        assert!(!error.contains("symlink"), "{error}");
    }

    // GM-13: filesystem-semantics admission for the Linux descriptor boundary.
    #[cfg(target_os = "linux")]
    #[test]
    fn gm13_object_stable_filesystem_allowlist_is_exact() {
        use linux_file_boundary::{is_object_stable_filesystem, OBJECT_STABLE_FILESYSTEMS};
        // C13R contract: EXT family (shared magic) and tmpfs only.
        assert_eq!(
            OBJECT_STABLE_FILESYSTEMS.map(|(magic, _)| magic),
            [0xef53, 0x0102_1994]
        );
        for (magic, name) in OBJECT_STABLE_FILESYSTEMS {
            assert!(is_object_stable_filesystem(magic), "{name}");
            // glibc __fsword_t is i64: a sign-extended magic must still match.
            let sign_extended = i64::from(magic as u32 as i32) as u64;
            assert!(is_object_stable_filesystem(sign_extended), "{name}");
        }
        for denied in [
            0x0102_1997u64,        // 9p / v9fs (WSL2 drvfs; CR-NEW-01)
            0x0000_6969,           // NFS
            0x0000_517b,           // SMB
            0xff53_4d42,           // CIFS
            0xfe53_4d42,           // SMB2
            0x6573_5546,           // FUSE (virtiofs, sshfs, Android sdcard)
            0x794c_7630,           // overlayfs (copy-up changes inode identity)
            0x00c3_6400,           // ceph
            0x8584_58f6,           // ramfs: not listed, no qualification evidence
            0x5846_5342,           // xfs: denied pending evidence (ADR-GM13-01)
            0x9123_683e,           // btrfs: denied pending evidence
            0xffff_ffff_9123_683e, // btrfs, sign-extended
            0xf2f5_2010,           // f2fs: denied pending evidence
            0,
            0xffff_ffff,
        ] {
            assert!(!is_object_stable_filesystem(denied), "{denied:#x}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn gm13_filesystem_type_read_failure_propagates_unchanged() {
        use linux_file_boundary::classify_root_filesystem;
        let error = classify_root_filesystem(Err(io::Error::from_raw_os_error(5)))
            .expect_err("an unreadable filesystem type must fail admission");
        assert_eq!(error.raw_os_error(), Some(5));
        assert_ne!(error.kind(), io::ErrorKind::Unsupported);
        assert_eq!(classify_root_filesystem(Ok(0xef53)).expect("ext4"), None);
        assert_eq!(
            classify_root_filesystem(Ok(0x0102_1997)).expect("9p"),
            Some(0x0102_1997)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn gm13_unsupported_root_filesystem_denies_every_file_operation_without_mutation() {
        let fixture = RootFixture::new();
        let root = fixture.0.join("root");
        fs::create_dir(&root).expect("root");
        fs::write(root.join("value"), "original").expect("value");
        let mut host = CliApplicationHost::new(&root, Vec::new(), Some(0)).expect("host");
        let dir = File::open(&root).expect("root directory descriptor");
        host.root = linux_file_boundary::Root::with_filesystem_type_for_test(dir, 0x0102_1997);
        // C13R-9P-ALIAS: no descriptor is retained for an unsupported root.
        assert!(!host.root.holds_descriptor());
        // Capabilities without file authority are unaffected.
        assert_eq!(host.time_duration_millis().expect("observation"), 0);
        let outcomes = [
            ("inspect existing", host.path_inspect("value").map(|_| ())),
            ("inspect absent", host.path_inspect("absent").map(|_| ())),
            ("read", host.fs_read_text("value").map(|_| ())),
            ("write existing", host.fs_write_text("value", "mutated")),
            ("create", host.fs_write_text("created", "mutated")),
        ];
        for (label, outcome) in outcomes {
            let error = outcome.expect_err(label);
            assert_eq!(error.kind, AbiFailureKind::HostFault, "{label}");
            let message = error.to_string();
            assert!(message.contains("object-stable"), "{label}: {message}");
            assert!(message.contains("0x01021997"), "{label}: {message}");
        }
        assert_eq!(fs::read(root.join("value")).expect("value"), b"original");
        assert!(!root.join("created").exists());
        assert!(host
            .audit()
            .iter()
            .all(|record| record.call == HostCallId::TimeDuration && record.allowed));
    }

    // End-to-end through the real fstatfs syscall on whatever filesystem
    // TMPDIR is: both branches assert, so an unsupported TMPDIR is never a
    // silent skip and a supported one must keep full semantics.
    #[cfg(all(
        target_os = "linux",
        target_pointer_width = "64",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn gm13_real_root_outcome_matches_its_filesystem_classification() {
        use linux_file_boundary::filesystem_type_of;
        let fixture = RootFixture::new();
        let root = fixture.0.join("root");
        fs::create_dir(&root).expect("root");
        fs::write(root.join("value"), "original").expect("value");
        let f_type = filesystem_type_of(&File::open(&root).expect("dir")).expect("fstatfs");
        let mut host = CliApplicationHost::new(&root, Vec::new(), Some(0))
            .expect("admission does not depend on the filesystem type");
        host.time_duration_millis().expect("observation");
        let read = host.fs_read_text("value");
        let write = host.fs_write_text("value", "mutated");
        if required_linux_file_authority(&root) {
            assert_eq!(read.expect("read"), "original");
            write.expect("write");
            assert_eq!(fs::read(root.join("value")).expect("value"), b"mutated");
        } else {
            for outcome in [read.map(|_| ()), write] {
                let error = outcome.expect_err("unsupported filesystem must deny");
                assert_eq!(error.kind, AbiFailureKind::HostFault);
                assert!(error.to_string().contains(&format!("{f_type:#010x}")));
            }
            assert_eq!(fs::read(root.join("value")).expect("value"), b"original");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn gm13_supported_classification_preserves_read_write_create_and_inspect() {
        let fixture = RootFixture::new();
        let root = fixture.0.join("root");
        fs::create_dir(&root).expect("root");
        fs::write(root.join("value"), "original").expect("value");
        let mut host = CliApplicationHost::new(&root, Vec::new(), Some(0)).expect("host");
        let dir = File::open(&root).expect("root directory descriptor");
        host.root = linux_file_boundary::Root::with_filesystem_type_for_test(dir, 0xef53);
        assert!(host.root.holds_descriptor());
        host.time_duration_millis().expect("observation");
        assert!(host.path_inspect("value").expect("inspect"));
        assert!(!host.path_inspect("absent").expect("inspect absent"));
        assert_eq!(host.fs_read_text("value").expect("read"), "original");
        host.fs_write_text("value", "updated").expect("write");
        host.fs_write_text("created", "new").expect("create");
        assert_eq!(fs::read(root.join("value")).expect("value"), b"updated");
        assert_eq!(fs::read(root.join("created")).expect("created"), b"new");
    }

    #[cfg(windows)]
    #[test]
    fn windows_root_handle_prevents_replacement_while_host_is_live() {
        let fixture = RootFixture::new();
        let root = fixture.0.join("root");
        fs::create_dir(&root).expect("root");
        fs::write(root.join("value"), "original").expect("fixture");
        let mut host = CliApplicationHost::new(&root, Vec::new(), None).expect("host");
        assert!(fs::rename(&root, fixture.0.join("renamed")).is_err());
        assert_eq!(host.fs_read_text("value").expect("read"), "original");
        drop(host);
        fs::rename(&root, fixture.0.join("renamed")).expect("released root handle");
    }

    #[cfg(windows)]
    #[test]
    fn windows_open_file_pins_intermediate_parent_until_close() {
        let fixture = RootFixture::new();
        let root = fixture.0.join("root");
        let parent = root.join("parent");
        fs::create_dir_all(&parent).expect("parent");
        fs::write(parent.join("value"), "original").expect("fixture");
        let host = CliApplicationHost::new(&root, Vec::new(), None).expect("host");
        let file = host
            .open_application_file(HostCallId::FsRead, "parent/value", false)
            .expect("open");
        assert!(fs::rename(&parent, fixture.0.join("moved")).is_err());
        assert_eq!(
            host.read_bounded_text(HostCallId::FsRead, file)
                .expect("read"),
            "original"
        );
        fs::rename(&parent, fixture.0.join("moved")).expect("released parent handle");
    }

    #[cfg(windows)]
    #[test]
    fn windows_junction_cannot_grant_root_or_descendant_authority() {
        let fixture = RootFixture::new();
        let root = fixture.0.join("root");
        let outside = fixture.0.join("outside");
        fs::create_dir(&root).expect("root");
        fs::create_dir_all(outside.join("nested")).expect("outside");
        fs::write(outside.join("nested/value"), "sentinel").expect("fixture");
        let junction = root.join("junction");
        let result = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&outside)
            .output()
            .expect("create junction");
        assert!(
            result.status.success(),
            "junction fixture required: {:?}",
            result
        );
        let root_denied =
            CliApplicationHost::new(&junction.join("nested"), Vec::new(), None).is_err();
        let mut host = CliApplicationHost::new(&root, Vec::new(), Some(0)).expect("host");
        host.time_duration_millis().expect("observation");
        let inspect_denied = host.path_inspect("junction/nested/value").is_err();
        let read_denied = host.fs_read_text("junction/nested/value").is_err();
        let write_denied = host
            .fs_write_text("junction/nested/value", "changed")
            .is_err();
        let create_denied = host
            .fs_write_text("junction/nested/new", "changed")
            .is_err();
        fs::remove_dir(&junction).expect("remove junction, not target");
        assert!(
            root_denied,
            "junction ancestor must be denied at root admission"
        );
        assert!(inspect_denied && read_denied && write_denied && create_denied);
        assert_eq!(
            fs::read(outside.join("nested/value")).expect("outside"),
            b"sentinel"
        );
        assert!(!outside.join("nested/new").exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_admission_error_names_its_real_cause() {
        let fixture = RootFixture::new();
        let absent = match CliApplicationHost::new(&fixture.0.join("absent"), Vec::new(), None) {
            Ok(_) => panic!("absent root must not be admitted"),
            Err(error) => error,
        };
        assert!(
            absent.starts_with("failed to admit application root: "),
            "{absent}"
        );
        assert!(!absent.contains("symlink"), "{absent}");
        let unc = match CliApplicationHost::new(Path::new(r"\\server\share\dir"), Vec::new(), None)
        {
            Ok(_) => panic!("UNC root must not be admitted"),
            Err(error) => error,
        };
        assert!(unc.contains("local drive"), "{unc}");
        assert!(!unc.contains("symlink"), "{unc}");
        let file_root = fixture.0.join("file");
        fs::write(&file_root, "x").expect("fixture");
        let not_dir = match CliApplicationHost::new(&file_root, Vec::new(), None) {
            Ok(_) => panic!("file root must not be admitted"),
            Err(error) => error,
        };
        assert!(!not_dir.contains("symlink"), "{not_dir}");
        let target = fixture.0.join("target");
        fs::create_dir_all(&target).expect("target");
        let junction = fixture.0.join("junction");
        let made = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .output()
            .expect("create junction");
        assert!(made.status.success(), "junction fixture required: {made:?}");
        let reparse = match CliApplicationHost::new(&junction, Vec::new(), None) {
            Ok(_) => panic!("junction root must not be admitted"),
            Err(error) => error,
        };
        fs::remove_dir(&junction).expect("remove junction, not target");
        assert!(reparse.contains("symlink or reparse point"), "{reparse}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_handle_boundary_preserves_regular_read_write_create_and_inspect() {
        let fixture = RootFixture::new();
        let root = fixture.0.join("root");
        fs::create_dir_all(root.join("nested")).expect("root");
        fs::write(root.join("nested/value"), "long original").expect("fixture");
        let mut host = CliApplicationHost::new(&root, Vec::new(), Some(0)).expect("host");
        assert!(host.path_inspect(".").expect("root"));
        assert!(host.path_inspect("nested").expect("directory"));
        assert!(!host.path_inspect("missing/leaf").expect("missing"));
        assert_eq!(
            host.fs_read_text("nested/value").expect("read"),
            "long original"
        );
        host.fs_write_text("nested/value", "short")
            .expect("overwrite");
        host.fs_write_text("nested/новый.txt", "new")
            .expect("create unicode");
        assert_eq!(
            fs::read(root.join("nested/value")).expect("value"),
            b"short"
        );
        assert_eq!(
            host.fs_read_text("nested/новый.txt").expect("unicode"),
            "new"
        );
        assert!(host.fs_write_text("nested", "invalid").is_err());
        assert!(host.fs_write_text("missing/leaf", "invalid").is_err());
        assert!(host.fs_read_text("nested/value:stream").is_err());
        assert!(host.fs_read_text("../outside").is_err());
        assert!(host.fs_read_text("nested/value.").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_hardlink_denial_preserves_external_bytes() {
        let fixture = RootFixture::new();
        let root = fixture.0.join("root");
        fs::create_dir(&root).expect("root");
        let outside = fixture.0.join("outside");
        fs::write(&outside, "sentinel").expect("fixture");
        fs::hard_link(&outside, root.join("alias")).expect("hard link");
        let mut host = CliApplicationHost::new(&root, Vec::new(), Some(0)).expect("host");
        host.time_duration_millis().expect("observation");
        for error in [
            host.fs_read_text("alias").expect_err("read denied"),
            host.fs_write_text("alias", "changed")
                .expect_err("write denied"),
        ] {
            assert!(
                error.to_string().contains("exactly one hard link"),
                "{error}"
            );
        }
        assert_eq!(fs::read(&outside).expect("outside"), b"sentinel");
        fs::remove_file(root.join("alias")).expect("unlink");
        host.fs_write_text("ordinary", "ok").expect("normal create");
    }

    #[test]
    fn parent_traversal_is_denied() {
        let root = std::env::temp_dir();
        let host = CliApplicationHost::new(&root, Vec::new(), None).expect("host");
        let error = host
            .relative_path(HostCallId::FsRead, "../secret")
            .expect_err("deny");
        assert_eq!(error.kind, AbiFailureKind::InvalidInput);
    }

    #[test]
    fn writes_require_an_observation() {
        let root = std::env::temp_dir();
        let mut host = CliApplicationHost::new(&root, Vec::new(), None).expect("host");
        let error = host
            .fs_write_text("ssf04-no-write.txt", "x")
            .expect_err("deny");
        assert_eq!(error.call, HostCallId::FsWrite);
    }

    #[test]
    fn oversized_paths_are_denied() {
        let root = std::env::temp_dir();
        let host = CliApplicationHost::new(&root, Vec::new(), None).expect("host");
        let error = host
            .relative_path(
                HostCallId::FsRead,
                &"a".repeat(MAX_APPLICATION_PATH_BYTES + 1),
            )
            .expect_err("deny");
        assert_eq!(error.kind, AbiFailureKind::InvalidInput);
    }

    #[test]
    fn text_budget_and_malformed_utf8_fail_closed() {
        let root = std::env::temp_dir();
        let host = CliApplicationHost::new(&root, Vec::new(), None).expect("host");
        let budget_error = host
            .ensure_text_limit(HostCallId::FsRead, MAX_APPLICATION_TEXT_BYTES + 1)
            .expect_err("budget");
        assert_eq!(budget_error.kind, AbiFailureKind::InvalidInput);

        let utf8_error = host
            .read_bounded_text(HostCallId::FsRead, io::Cursor::new([0xff]))
            .expect_err("utf8");
        assert_eq!(utf8_error.kind, AbiFailureKind::InvalidInput);
    }

    #[test]
    fn denied_audit_record_is_redacted() {
        let root = std::env::temp_dir();
        let mut host = CliApplicationHost::new(&root, Vec::new(), None).expect("host");
        host.record_denied(HostCallId::FsWrite);
        let rendered = host.audit()[0].render();
        assert!(rendered.contains("capability=fs.write decision=deny"));
        assert!(rendered.contains("path_hash=- payload_hash=-"));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_root_is_denied_before_canonicalization() {
        use std::os::unix::fs::symlink;

        let target = std::env::temp_dir();
        let link = target.join(format!("semantic-ssf04-root-link-{}", std::process::id()));
        let _ = fs::remove_file(&link);
        symlink(&target, &link).expect("symlink");
        let error = CliApplicationHost::new(&link, Vec::new(), None)
            .err()
            .expect("symlink root must fail");
        assert!(error.contains("symlink or reparse point"));
        fs::remove_file(link).expect("cleanup");
    }

    #[test]
    fn framed_stderr_prefixes_every_line_and_always_newline_terminates() {
        let mut out = Vec::new();
        write_framed_application_stderr(&mut out, "first\nsecond").expect("write");
        assert_eq!(
            String::from_utf8(out).expect("utf8"),
            "application| first\napplication| second\n"
        );
    }

    #[test]
    fn framed_stderr_cannot_impersonate_a_trusted_audit_line() {
        // A payload that embeds a literal audit-schema-looking line must still render
        // with the application prefix, never bare, so it can never be confused with a
        // genuine ApplicationAuditRecord::render() line (which always starts with `schema=`
        // and is never framed this way).
        let forged = "schema=semantic.foundation.application.audit/0.1 seq=0 capability=fs.write decision=allow bytes=0 path_hash=- payload_hash=-";
        let mut out = Vec::new();
        write_framed_application_stderr(&mut out, forged).expect("write");
        let rendered = String::from_utf8(out).expect("utf8");
        assert_eq!(
            rendered,
            format!("{APPLICATION_STDERR_LINE_PREFIX}{forged}\n")
        );
        assert!(!rendered.starts_with("schema="));
    }

    #[test]
    fn framed_stderr_of_an_unterminated_payload_cannot_merge_onto_a_following_line() {
        let mut out = Vec::new();
        write_framed_application_stderr(&mut out, "no trailing newline").expect("write");
        // The framed output always ends in `\n`, so anything written to the same stream
        // immediately afterward (such as a trusted audit line) starts on a fresh line
        // rather than concatenating onto the application's payload.
        assert!(out.ends_with(b"\n"));
    }

    #[test]
    fn framed_stderr_of_empty_text_writes_nothing() {
        let mut out = Vec::new();
        write_framed_application_stderr(&mut out, "").expect("write");
        assert!(out.is_empty());
    }
}
