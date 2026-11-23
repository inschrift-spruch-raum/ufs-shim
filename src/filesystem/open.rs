use std::ops::{BitOr, BitOrAssign};

use super::address::Entry;
use super::metadata::CreateAttrs;

/// The normalized rights requested or granted. This value alone is not proof of access.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AccessIntent(u16);

impl AccessIntent {
    pub const READ_DATA: Self = Self(1 << 0);
    pub const WRITE_DATA: Self = Self(1 << 1);
    pub const APPEND_DATA: Self = Self(1 << 2);
    pub const LIST_DIRECTORY: Self = Self(1 << 3);
    pub const SEARCH_DIRECTORY: Self = Self(1 << 4);
    pub const READ_ATTRIBUTES: Self = Self(1 << 5);
    pub const WRITE_ATTRIBUTES: Self = Self(1 << 6);
    pub const CREATE_CHILD: Self = Self(1 << 7);
    pub const DELETE: Self = Self(1 << 8);
    pub const DELETE_CHILD: Self = Self(1 << 9);
    pub const RENAME_SOURCE: Self = Self(1 << 10);
    pub const RENAME_TARGET: Self = Self(1 << 11);

    #[must_use]
    pub const fn contains(self, rights: Self) -> bool {
        self.0 & rights.0 == rights.0
    }

    #[must_use]
    pub const fn intersects(self, rights: Self) -> bool {
        self.0 & rights.0 != 0
    }
}

impl BitOr for AccessIntent {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for AccessIntent {
    fn bitor_assign(&mut self, rhs: Self) {
        *self = *self | rhs;
    }
}

/// Which side coordinates the Windows share check, if any.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharePolicy {
    NoWindowsSharing,
    CheckedByWinFsp,
    CheckExplicit(ShareRights),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShareRights {
    pub read: bool,
    pub write: bool,
    pub delete: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KindConstraint {
    Any,
    File,
    Directory,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenMode {
    Existing,
    CreateNew,
    OpenOrCreate,
    TruncateExisting,
    TruncateOrCreate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenOutcome {
    OpenedExisting,
    Created,
    TruncatedExisting,
}

/// Open disposition and the conditions that must all be satisfied atomically.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpenIntent {
    pub mode: OpenMode,
    pub kind: KindConstraint,
    pub access: AccessIntent,
    pub share: SharePolicy,
    pub create: Option<CreateAttrs>,
    pub allocation: Option<u64>,
    pub delete_on_cleanup: bool,
}

/// Successful open and the independent resources associated with it.
pub struct Opened<N, H> {
    pub entry: Entry<N>,
    pub handle: H,
    pub outcome: OpenOutcome,
    /// Dropped at native cleanup, not at final handle release.
    pub admission: Option<ClientLease>,
    /// An approved deletion to be published only on the native cleanup signal.
    pub on_cleanup: Option<Box<dyn PreparedUnlink>>,
}

/// Foreground permission or sharing guard. Dropping it does not close the handle.
pub struct ClientLease {
    _guard: Box<dyn Send>,
}

impl ClientLease {
    /// Hold an implementation-owned guard until native cleanup or fallback release.
    #[must_use]
    pub fn from_guard(guard: impl Send + 'static) -> Self {
        Self {
            _guard: Box::new(guard),
        }
    }
}

/// An infallible publication already reserved for an exact name binding.
/// Dropping the last unconsumed approval revokes rather than unlinks.
pub trait PreparedUnlink: Send + 'static {
    /// Remove the reserved binding; already open objects stay alive.
    fn publish(self: Box<Self>);
}
