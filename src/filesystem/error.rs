use std::fmt;

/// A file operation failure independent of the OS protocol.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum FsError {
    NotFound,
    ParentMissing,
    Exists,
    NotDirectory,
    IsDirectory,
    BadHandle,
    StaleBinding,
    InvalidName,
    NameTooLong,
    InvalidArgument,
    InvalidCursor,
    AccessDenied,
    SharingViolation,
    DeletePending,
    NotEmpty,
    ReadOnly,
    Unsupported,
    NoSpace,
    ResourceLimit,
    Io,
    /// The implementation cannot safely admit further mutations.
    Degraded,
}

pub type FsResult<T> = Result<T, FsError>;

impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotFound => "name not found",
            Self::ParentMissing => "parent directory not found",
            Self::Exists => "name already exists",
            Self::NotDirectory => "not a directory",
            Self::IsDirectory => "is a directory",
            Self::BadHandle => "invalid or closed handle",
            Self::StaleBinding => "stale object or name binding",
            Self::InvalidName => "invalid portable name",
            Self::NameTooLong => "name exceeds the component limit",
            Self::InvalidArgument => "invalid argument",
            Self::InvalidCursor => "invalid directory cursor",
            Self::AccessDenied => "access denied",
            Self::SharingViolation => "incompatible sharing request",
            Self::DeletePending => "name is pending deletion",
            Self::NotEmpty => "directory not empty",
            Self::ReadOnly => "read-only filesystem",
            Self::Unsupported => "operation not supported",
            Self::NoSpace => "no space available",
            Self::ResourceLimit => "request or resource limit reached",
            Self::Io => "I/O failure",
            Self::Degraded => "filesystem cannot safely continue changing data",
        })
    }
}

impl std::error::Error for FsError {}
