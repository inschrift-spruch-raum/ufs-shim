use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ::windows::Win32::Foundation::{
    NTSTATUS, STATUS_ACCESS_DENIED, STATUS_DELETE_PENDING, STATUS_DIRECTORY_NOT_EMPTY,
    STATUS_DISK_FULL, STATUS_FILE_DELETED, STATUS_FILE_IS_A_DIRECTORY,
    STATUS_INSUFFICIENT_RESOURCES, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_IO_DEVICE_ERROR, STATUS_MEDIA_WRITE_PROTECTED, STATUS_NAME_TOO_LONG,
    STATUS_NOT_A_DIRECTORY, STATUS_NOT_SUPPORTED, STATUS_OBJECT_NAME_COLLISION,
    STATUS_OBJECT_NAME_INVALID, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND,
    STATUS_SHARING_VIOLATION,
};

use crate::{
    AccessIntent as Access, Attributes, CreateAttrs, CreateOwner, FsError, FsResult,
    KindConstraint, Name, NameAt, NodeAddress, NodeKind, SpaceInfo, TimeUpdate, WindowsAttrs,
};

pub(crate) const DIRECTORY_FILE: u32 = 0x0000_0001;
pub(crate) const NON_DIRECTORY_FILE: u32 = 0x0000_0040;
pub(crate) const DELETE_ON_CLOSE: u32 = 0x0000_1000;
const PORTABLE_OPTIONS: u32 = DIRECTORY_FILE
    | NON_DIRECTORY_FILE
    | DELETE_ON_CLOSE
    | 0x0000_0002 // WRITE_THROUGH
    | 0x0000_0004 // SEQUENTIAL_ONLY
    | 0x0000_0008 // NO_INTERMEDIATE_BUFFERING
    | 0x0000_0010 // SYNCHRONOUS_IO_ALERT
    | 0x0000_0020 // SYNCHRONOUS_IO_NONALERT
    | 0x0000_0100 // COMPLETE_IF_OPLOCKED
    | 0x0000_0200 // NO_EA_KNOWLEDGE
    | 0x0000_0800 // RANDOM_ACCESS
    | 0x0000_4000 // OPEN_FOR_BACKUP_INTENT (never bypasses authorization)
    | 0x0020_0000 // OPEN_REPARSE_POINT: no-follow is satisfied by ordinary objects
    | 0x0080_0000; // OPEN_FOR_FREE_SPACE_QUERY (does not change access checks)

const READ_ONLY: u32 = 0x0001;
const HIDDEN: u32 = 0x0002;
const SYSTEM: u32 = 0x0004;
const DIRECTORY: u32 = 0x0010;
const ARCHIVE: u32 = 0x0020;
const NORMAL: u32 = 0x0080;
const TEMPORARY: u32 = 0x0100;
const NOT_CONTENT_INDEXED: u32 = 0x2000;
const BASIC_ATTRIBUTES: [(u32, WindowsAttrs); 6] = [
    (READ_ONLY, WindowsAttrs::READ_ONLY),
    (HIDDEN, WindowsAttrs::HIDDEN),
    (SYSTEM, WindowsAttrs::SYSTEM),
    (ARCHIVE, WindowsAttrs::ARCHIVE),
    (TEMPORARY, WindowsAttrs::TEMPORARY),
    (NOT_CONTENT_INDEXED, WindowsAttrs::NOT_CONTENT_INDEXED),
];

pub(crate) fn status(error: FsError) -> NTSTATUS {
    match error {
        FsError::NotFound => STATUS_OBJECT_NAME_NOT_FOUND,
        FsError::ParentMissing => STATUS_OBJECT_PATH_NOT_FOUND,
        FsError::Exists => STATUS_OBJECT_NAME_COLLISION,
        FsError::NotDirectory => STATUS_NOT_A_DIRECTORY,
        FsError::IsDirectory => STATUS_FILE_IS_A_DIRECTORY,
        FsError::BadHandle => STATUS_INVALID_HANDLE,
        FsError::StaleBinding => STATUS_FILE_DELETED,
        FsError::InvalidName => STATUS_OBJECT_NAME_INVALID,
        FsError::NameTooLong => STATUS_NAME_TOO_LONG,
        FsError::InvalidArgument | FsError::InvalidCursor => STATUS_INVALID_PARAMETER,
        FsError::AccessDenied => STATUS_ACCESS_DENIED,
        FsError::SharingViolation => STATUS_SHARING_VIOLATION,
        FsError::DeletePending => STATUS_DELETE_PENDING,
        FsError::NotEmpty => STATUS_DIRECTORY_NOT_EMPTY,
        FsError::ReadOnly => STATUS_MEDIA_WRITE_PROTECTED,
        FsError::Unsupported => STATUS_NOT_SUPPORTED,
        FsError::NoSpace => STATUS_DISK_FULL,
        FsError::ResourceLimit => STATUS_INSUFFICIENT_RESOURCES,
        FsError::Io | FsError::Degraded => STATUS_IO_DEVICE_ERROR,
    }
}

pub(crate) fn name(value: &[u16], limit: u16) -> FsResult<Name> {
    if value.len() > usize::from(limit) {
        return Err(FsError::NameTooLong);
    }
    let string = String::from_utf16(value).map_err(|_| FsError::InvalidName)?;
    if string.len() > usize::from(limit) {
        return Err(FsError::NameTooLong);
    }
    Name::parse(&string)
}

pub(crate) fn path(value: &[u16], limit: u16) -> FsResult<Vec<Name>> {
    let Some((&92, rest)) = value.split_first() else {
        return Err(FsError::InvalidName);
    };
    if rest.is_empty() {
        return Ok(Vec::new());
    }
    rest.split(|&c| c == 92).map(|c| name(c, limit)).collect()
}

pub(crate) fn address<N>(names: &[Name]) -> NodeAddress<'_, N> {
    if names.is_empty() {
        NodeAddress::Root
    } else {
        NodeAddress::Named(NameAt::FromRoot(names))
    }
}

pub(crate) fn kind(options: u32) -> FsResult<KindConstraint> {
    if options & !PORTABLE_OPTIONS != 0 {
        return Err(FsError::Unsupported);
    }
    match (
        options & DIRECTORY_FILE != 0,
        options & NON_DIRECTORY_FILE != 0,
    ) {
        (true, false) => Ok(KindConstraint::Directory),
        (false, true) => Ok(KindConstraint::File),
        (false, false) => Ok(KindConstraint::Any),
        (true, true) => Err(FsError::InvalidArgument),
    }
}

pub(crate) fn access(mask: u32, kind: KindConstraint) -> Access {
    let mut access = Access::default();
    // The low bits have different meanings for a file and a directory. For an
    // unconstrained open the downstream interprets only bits for the actual kind.
    let data = kind != KindConstraint::Directory;
    let dir = kind != KindConstraint::File;
    for (flag, included, right) in [
        (0x0001, data, Access::READ_DATA),
        (0x0001, dir, Access::LIST_DIRECTORY),
        (0x0002, data, Access::WRITE_DATA),
        (0x0002, dir, Access::CREATE_CHILD),
        (0x0004, data, Access::APPEND_DATA),
        (0x0004, dir, Access::CREATE_CHILD),
        (0x0020, dir, Access::SEARCH_DIRECTORY),
        (0x0040, dir, Access::DELETE_CHILD),
        (0x0080, true, Access::READ_ATTRIBUTES),
        (0x0100, true, Access::WRITE_ATTRIBUTES),
        (0x0001_0000, true, Access::DELETE | Access::RENAME_SOURCE),
    ] {
        if included && mask & flag != 0 {
            access |= right;
        }
    }
    if dir && mask & 0x0006 != 0 {
        access |= Access::RENAME_TARGET;
    }
    access
}

pub(crate) fn windows_attrs(bits: u32) -> FsResult<WindowsAttrs> {
    if bits
        & !(READ_ONLY
            | HIDDEN
            | SYSTEM
            | DIRECTORY
            | ARCHIVE
            | NORMAL
            | TEMPORARY
            | NOT_CONTENT_INDEXED)
        != 0
    {
        return Err(FsError::Unsupported);
    }
    Ok(BASIC_ATTRIBUTES
        .into_iter()
        .filter(|(native, _)| bits & native != 0)
        .fold(WindowsAttrs::default(), |attrs, (_, flag)| attrs | flag))
}

pub(crate) fn create_attrs(kind: KindConstraint, bits: u32) -> FsResult<CreateAttrs> {
    let directory = kind == KindConstraint::Directory;
    if !directory && bits & DIRECTORY != 0 {
        return Err(FsError::InvalidArgument);
    }
    Ok(CreateAttrs {
        kind: if directory {
            NodeKind::Directory
        } else {
            NodeKind::File
        },
        owner: CreateOwner::WindowsVolumeOwner,
        posix_mode: None,
        windows: windows_attrs(bits)?,
    })
}

pub(crate) fn attributes(attrs: Attributes) -> u32 {
    let kind = if attrs.kind == NodeKind::Directory {
        DIRECTORY
    } else {
        0
    };
    let bits = BASIC_ATTRIBUTES
        .into_iter()
        .filter(|(_, flag)| attrs.windows.contains(*flag))
        .fold(kind, |bits, (native, _)| bits | native);
    if bits == 0 { NORMAL } else { bits }
}

pub(crate) fn size(value: u64) -> FsResult<u64> {
    i64::try_from(value).map_err(|_| FsError::InvalidArgument)?;
    Ok(value)
}

pub(crate) fn allocation(attrs: Attributes, require_reported: bool, unit: u32) -> FsResult<u64> {
    let Some(allocated) = attrs.allocation else {
        return if require_reported {
            Err(FsError::Io)
        } else {
            let unit = u64::from(unit);
            size(
                attrs
                    .eof
                    .div_ceil(unit)
                    .checked_mul(unit)
                    .ok_or(FsError::Io)?,
            )
        };
    };
    if allocated < attrs.eof || !allocated.is_multiple_of(u64::from(unit)) {
        return Err(FsError::Io);
    }
    size(allocated)
}

fn windows_epoch() -> SystemTime {
    UNIX_EPOCH - Duration::from_hours(3_234_576)
}

pub(crate) fn to_filetime(time: SystemTime) -> FsResult<u64> {
    let duration = time
        .duration_since(windows_epoch())
        .map_err(|_| FsError::InvalidArgument)?;
    let ticks = u64::try_from(duration.as_nanos() / 100).map_err(|_| FsError::InvalidArgument)?;
    size(ticks)
}

pub(crate) fn from_filetime(ticks: u64) -> FsResult<TimeUpdate> {
    if ticks == 0 {
        return Ok(TimeUpdate::Keep);
    }
    let ticks = size(ticks)?;
    let duration = Duration::new(ticks / 10_000_000, (ticks % 10_000_000) as u32 * 100);
    windows_epoch()
        .checked_add(duration)
        .map(TimeUpdate::Set)
        .ok_or(FsError::InvalidArgument)
}

pub(crate) fn check_space(space: SpaceInfo) -> FsResult<SpaceInfo> {
    size(space.total_bytes)?;
    if space.available_bytes > space.free_bytes || space.free_bytes > space.total_bytes {
        return Err(FsError::Io);
    }
    Ok(space)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_standard_free_space_query_option() {
        assert_eq!(kind(0x0080_0021), Ok(KindConstraint::Directory));
    }
}
