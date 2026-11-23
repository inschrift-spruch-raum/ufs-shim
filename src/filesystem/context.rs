use std::num::NonZeroU64;

use super::address::{LinkId, NodeId};
use super::open::AccessIntent;

/// Requester's verified identity, when the native callback supplied one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestIdentity {
    Posix { uid: u32, gid: u32 },
    WindowsVolumeOwner,
    WindowsSystem,
}

/// Evidence for this operation. None of these cases bypasses filesystem policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Authorization {
    Unverified,
    /// A native security query, not permission to open or modify data.
    SecurityProbe,
    /// The private Linux mount requested the kernel's standard permission checks.
    PosixKernelChecked,
    /// The Windows access check granted these rights for this open request.
    WindowsAccessChecked {
        granted: AccessIntent,
    },
    /// Evidence belongs to this exact previously authorized object and binding.
    Opened {
        node: NodeId,
        link: Option<LinkId>,
        granted: AccessIntent,
    },
    /// Native volume management only; confers no right to read object data.
    VolumeManagement,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestClass {
    Application,
    PagingIo,
    Management,
}

/// Call-scoped evidence assembled by the shim from the native request.
/// A missing identity and an unverified authorization are not credentials.
#[derive(Debug)]
pub struct RequestContext {
    id: NonZeroU64,
    identity: Option<RequestIdentity>,
    authorization: Authorization,
    class: RequestClass,
}

impl RequestContext {
    #[must_use]
    pub const fn id(&self) -> NonZeroU64 {
        self.id
    }

    #[must_use]
    pub const fn identity(&self) -> Option<RequestIdentity> {
        self.identity
    }

    #[must_use]
    pub const fn authorization(&self) -> Authorization {
        self.authorization
    }

    #[must_use]
    pub const fn class(&self) -> RequestClass {
        self.class
    }

    #[cfg(any(
        test,
        all(target_os = "linux", feature = "platform-fuser"),
        all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
    ))]
    pub(crate) const fn new(
        id: NonZeroU64, identity: Option<RequestIdentity>, authorization: Authorization,
        class: RequestClass,
    ) -> Self {
        Self {
            id,
            identity,
            authorization,
            class,
        }
    }
}
