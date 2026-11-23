use std::{ffi::OsStr, io, time::SystemTime};

use fuser::{Errno, FileAttr, FileType, INodeNo, KernelConfig, MountOption, SessionACL, Version};

use crate::{
    AccessIntent, AccessMode, Attributes, Config, CreateAttrs, CreateOwner, DurabilityRequirement,
    FsError, FsResult, KindConstraint, Name, NodeKind, OpenIntent, OpenMode, RequestIdentity,
    SharePolicy, SpaceInfo, SyncLevel, SyncReceipt, TimeUpdate, VolumeGeometry, WindowsAttrs,
};

pub(super) fn options(config: &Config, source: String) -> fuser::Config {
    let mut native = fuser::Config::default();
    native.acl = SessionACL::Owner;
    native.mount_options = vec![
        MountOption::FSName(source),
        MountOption::DefaultPermissions,
        MountOption::CUSTOM(format!("max_read={}", config.limits.request_bytes.get())),
        MountOption::NoDev,
        MountOption::NoSuid,
        match config.options().mode {
            AccessMode::ReadOnly => MountOption::RO,
            AccessMode::ReadWrite => MountOption::RW,
        },
    ];
    // The initial profile uses fuser's single worker. Both dispatch modes remain
    // valid; Auto does not promise that the adapter dispatches in parallel.
    native
}

pub(super) fn init(config: &Config, kernel: &mut KernelConfig) -> io::Result<()> {
    if config.options().mode == AccessMode::ReadWrite {
        if kernel.kernel_abi() < Version(7, 10) {
            return Err(io::Error::from_raw_os_error(libc::EPROTO));
        }
        let requested = u32::try_from(config.limits.request_bytes.get()).unwrap_or(u32::MAX);
        if let Err(nearest) = kernel.set_max_write(requested)
            && (nearest > requested || kernel.set_max_write(nearest).is_err())
        {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
    }
    // This fixed fuser version defaults to ASYNC_READ, BIG_WRITES and optional
    // MAX_PAGES. In particular, it does not negotiate WRITEBACK_CACHE, DONT_MASK,
    // ATOMIC_O_TRUNC, PASSTHROUGH, EXPORT_SUPPORT, NO_OPEN or READDIRPLUS.
    Ok(())
}

pub(super) fn identity(request: &fuser::Request) -> FsResult<RequestIdentity> {
    let (Some(uid), Some(gid)) = (request.uid(), request.gid()) else {
        return Err(FsError::AccessDenied);
    };
    Ok(RequestIdentity::Posix { uid, gid })
}

pub(super) fn component(geometry: &VolumeGeometry, name: &OsStr) -> FsResult<Name> {
    Name::from_os_component(name, geometry.max_name_bytes.get())
}

pub(super) const fn kind(kind: NodeKind) -> FileType {
    match kind {
        NodeKind::File => FileType::RegularFile,
        NodeKind::Directory => FileType::Directory,
    }
}

pub(super) fn attr(
    ino: INodeNo, attrs: Attributes, geometry: &VolumeGeometry,
) -> FsResult<FileAttr> {
    if attrs.posix.mode & !0o777 != 0
        || attrs.posix.uid == u32::MAX
        || attrs.posix.gid == u32::MAX
        || i64::try_from(attrs.eof).is_err()
    {
        return Err(FsError::Io);
    }
    Ok(FileAttr {
        ino,
        size: attrs.eof,
        // The wire uses 512-byte blocks. Unknown allocation is not logical EOF.
        blocks: attrs.allocation.map_or(0, |bytes| bytes.div_ceil(512)),
        atime: attrs.times.accessed,
        mtime: attrs.times.modified,
        ctime: attrs.times.changed,
        crtime: attrs.times.created.unwrap_or(SystemTime::UNIX_EPOCH),
        kind: kind(attrs.kind),
        perm: attrs.posix.mode,
        nlink: attrs.links,
        uid: attrs.posix.uid,
        gid: attrs.posix.gid,
        rdev: 0,
        blksize: geometry.allocation_unit_bytes.get(),
        flags: 0,
    })
}

pub(super) fn space(geometry: &VolumeGeometry, info: SpaceInfo, reply: fuser::ReplyStatfs) {
    if info.available_bytes > info.free_bytes
        || info.free_bytes > info.total_bytes
        || info.nodes.is_some_and(|nodes| nodes.free > nodes.total)
    {
        reply.error(Errno::EIO);
        return;
    }
    let block_size = geometry.allocation_unit_bytes.get();
    let unit = u64::from(block_size);
    let (nodes, free_nodes) = info.nodes.map_or((0, 0), |n| (n.total, n.free));
    reply.statfs(
        info.total_bytes / unit,
        info.free_bytes / unit,
        info.available_bytes / unit,
        nodes,
        free_nodes,
        block_size,
        u32::from(geometry.max_name_bytes.get()),
        block_size,
    );
}

pub(super) const fn checked_sync(
    requirement: DurabilityRequirement, level: SyncLevel, receipt: SyncReceipt,
) -> FsResult<()> {
    match (requirement, level, receipt) {
        (_, SyncLevel::ReportWriteErrors, SyncReceipt::ErrorsChecked)
        | (_, SyncLevel::Data | SyncLevel::DataAndMetadata, SyncReceipt::Stable)
        | (
            DurabilityRequirement::AllowVolatile,
            SyncLevel::Data | SyncLevel::DataAndMetadata,
            SyncReceipt::Volatile,
        ) => Ok(()),
        (_, _, _) => Err(FsError::Io),
    }
}

pub(super) const fn errno(error: FsError) -> Errno {
    match error {
        FsError::NotFound | FsError::ParentMissing => Errno::ENOENT,
        FsError::Exists => Errno::EEXIST,
        FsError::NotDirectory => Errno::ENOTDIR,
        FsError::IsDirectory => Errno::EISDIR,
        FsError::BadHandle => Errno::EBADF,
        FsError::StaleBinding => Errno::ESTALE,
        FsError::InvalidName | FsError::InvalidArgument | FsError::InvalidCursor => Errno::EINVAL,
        FsError::NameTooLong => Errno::ENAMETOOLONG,
        FsError::AccessDenied | FsError::SharingViolation | FsError::DeletePending => Errno::EACCES,
        FsError::NotEmpty => Errno::ENOTEMPTY,
        FsError::ReadOnly => Errno::EROFS,
        FsError::Unsupported => Errno::EOPNOTSUPP,
        FsError::NoSpace => Errno::ENOSPC,
        FsError::ResourceLimit => Errno::ENOMEM,
        FsError::Io | FsError::Degraded => Errno::EIO,
    }
}

// glibc hides O_LARGEFILE on x86-64, but the kernel forwards its UAPI bit.
#[cfg(target_arch = "x86_64")]
const LARGEFILE: i32 = 0x8000;
#[cfg(not(target_arch = "x86_64"))]
const LARGEFILE: i32 = libc::O_LARGEFILE;

pub(super) fn open(
    flags: i32, kind: NodeKind, create: Option<CreateAttrs>,
) -> FsResult<OpenIntent> {
    const ALLOWED: i32 = libc::O_ACCMODE
        | libc::O_CREAT
        | libc::O_EXCL
        | libc::O_TRUNC
        | libc::O_APPEND
        | libc::O_NONBLOCK
        | libc::O_SYNC
        | libc::O_DSYNC
        | libc::O_DIRECTORY
        | libc::O_NOFOLLOW
        | libc::O_CLOEXEC
        | LARGEFILE;
    if flags & !ALLOWED != 0 {
        return Err(FsError::Unsupported);
    }
    let access = match flags & libc::O_ACCMODE {
        libc::O_RDONLY => AccessIntent::READ_DATA,
        libc::O_WRONLY => AccessIntent::WRITE_DATA,
        libc::O_RDWR => AccessIntent::READ_DATA | AccessIntent::WRITE_DATA,
        _ => return Err(FsError::InvalidArgument),
    };
    let (kind, mut access) = match kind {
        NodeKind::Directory if access.contains(AccessIntent::WRITE_DATA) => {
            return Err(FsError::IsDirectory);
        }
        NodeKind::Directory => (KindConstraint::Directory, AccessIntent::LIST_DIRECTORY),
        NodeKind::File if flags & libc::O_DIRECTORY != 0 => return Err(FsError::NotDirectory),
        NodeKind::File => (KindConstraint::File, access),
    };
    access |= AccessIntent::READ_ATTRIBUTES;
    if access.contains(AccessIntent::WRITE_DATA) && flags & libc::O_APPEND != 0 {
        access |= AccessIntent::APPEND_DATA;
    }
    // We did not negotiate ATOMIC_O_TRUNC. A separate kernel setattr is
    // authoritative, so replaying a truncation here would discard newer data.
    let mode = if create.is_none() {
        OpenMode::Existing
    } else if flags & libc::O_EXCL != 0 {
        OpenMode::CreateNew
    } else {
        OpenMode::OpenOrCreate
    };
    Ok(OpenIntent {
        mode,
        kind,
        access,
        share: SharePolicy::NoWindowsSharing,
        create,
        allocation: None,
        delete_on_cleanup: false,
    })
}

pub(super) fn create(kind: NodeKind, mode: u32, owner: fuser::Owner) -> FsResult<CreateAttrs> {
    if owner.uid == u32::MAX || owner.gid == u32::MAX {
        return Err(FsError::Unsupported);
    }
    Ok(CreateAttrs {
        kind,
        owner: CreateOwner::Posix {
            uid: owner.uid,
            gid: owner.gid,
        },
        // Without DONT_MASK, the supplied mode has already been masked.
        posix_mode: Some(permission_bits(mode, kind)?),
        windows: WindowsAttrs::default(),
    })
}

pub(super) fn permission_bits(mode: u32, kind: NodeKind) -> FsResult<u16> {
    let expected_type = match kind {
        NodeKind::File => libc::S_IFREG,
        NodeKind::Directory => libc::S_IFDIR,
    };
    let file_type = mode & libc::S_IFMT;
    if file_type != 0 && file_type != expected_type {
        return Err(FsError::Unsupported);
    }
    let mode = mode & !libc::S_IFMT;
    if mode & !0o777 != 0 {
        return Err(FsError::Unsupported);
    }
    u16::try_from(mode).map_err(|_| FsError::InvalidArgument)
}

pub(super) const fn time(value: Option<fuser::TimeOrNow>) -> TimeUpdate {
    match value {
        Some(fuser::TimeOrNow::SpecificTime(time)) => TimeUpdate::Set(time),
        Some(fuser::TimeOrNow::Now) => TimeUpdate::Now,
        None => TimeUpdate::Keep,
    }
}

pub(super) fn range(offset: u64, len: usize) -> FsResult<()> {
    let len = u64::try_from(len).map_err(|_| FsError::InvalidArgument)?;
    if offset
        .checked_add(len)
        .is_none_or(|end| i64::try_from(end).is_err())
    {
        return Err(FsError::InvalidArgument);
    }
    Ok(())
}
