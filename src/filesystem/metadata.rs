use std::time::SystemTime;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NodeKind {
    File,
    Directory,
}

/// Metadata from one observation or commit, not from multiple snapshots.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Attributes {
    pub kind: NodeKind,
    /// Logical end of file in bytes.
    pub eof: u64,
    /// Allocation in bytes if known; not a second spelling of EOF.
    pub allocation: Option<u64>,
    pub links: u32,
    pub times: Times,
    pub posix: PosixAttrs,
    pub windows: WindowsAttrs,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Times {
    pub accessed: SystemTime,
    pub modified: SystemTime,
    pub changed: SystemTime,
    pub created: Option<SystemTime>,
}

/// POSIX permission/ownership projection, without file type bits in `mode`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PosixAttrs {
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
}

/// Portable Windows basic flags. Directory and normal are inferred in the adapter.
/// The default is an empty set.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WindowsAttrs(u8);

impl WindowsAttrs {
    pub const READ_ONLY: Self = Self(1 << 0);
    pub const HIDDEN: Self = Self(1 << 1);
    pub const SYSTEM: Self = Self(1 << 2);
    pub const ARCHIVE: Self = Self(1 << 3);
    pub const TEMPORARY: Self = Self(1 << 4);
    pub const NOT_CONTENT_INDEXED: Self = Self(1 << 5);

    #[must_use]
    pub const fn contains(self, flags: Self) -> bool {
        self.0 & flags.0 == flags.0
    }

    /// Remove the supplied flags without affecting any others.
    #[must_use]
    pub const fn difference(self, flags: Self) -> Self {
        Self(self.0 & !flags.0)
    }
}

impl std::ops::BitOr for WindowsAttrs {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// Owner selected by the authorized creation request, not the request identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CreateOwner {
    Posix { uid: u32, gid: u32 },
    WindowsVolumeOwner,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CreateAttrs {
    pub kind: NodeKind,
    pub owner: CreateOwner,
    /// An already-masked POSIX mode when the request supplies one.
    pub posix_mode: Option<u16>,
    pub windows: WindowsAttrs,
}

/// Apply all supplied updates atomically. Omitted fields are unchanged.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AttributePatch {
    pub size: Option<SizeUpdate>,
    pub times: TimesPatch,
    pub posix: Option<PosixAttrsPatch>,
    pub windows: Option<WindowsAttrsPatch>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SizeUpdate {
    EndOfFile(u64),
    /// Shrinking allocation below EOF also truncates the data.
    Allocation(u64),
    /// Reset EOF to zero without replacing the underlying object.
    OverwriteReset {
        allocation: Option<u64>,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TimeUpdate {
    #[default]
    Keep,
    Set(SystemTime),
    Now,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TimesPatch {
    pub accessed: TimeUpdate,
    pub modified: TimeUpdate,
    pub changed: TimeUpdate,
    pub created: TimeUpdate,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PosixAttrsPatch {
    pub mode: Option<u16>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowsAttrsPatch {
    Replace(WindowsAttrs),
    /// Set and clear the specified flags; the sets must not overlap.
    Merge {
        set: WindowsAttrs,
        clear: WindowsAttrs,
    },
}

/// Space available at the time of observation, possibly limited for this caller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpaceInfo {
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub available_bytes: u64,
    pub nodes: Option<NodeSpace>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NodeSpace {
    pub total: u64,
    pub free: u64,
}
