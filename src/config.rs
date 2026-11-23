use std::num::{NonZeroU16, NonZeroU32, NonZeroUsize};

use crate::filesystem::PORTABLE_NAME_MAX_BYTES;

/// Requirements supplied by the caller, not the result of negotiation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VolumeOptions {
    pub mode: AccessMode,
    pub durability: DurabilityRequirement,
    pub dispatch: DispatchPolicy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessMode {
    ReadOnly,
    ReadWrite,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DurabilityRequirement {
    AllowVolatile,
    RequireStable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DispatchPolicy {
    /// Let the shim choose; does not promise parallel requests or a thread count.
    Auto,
    /// At most one application request at a time enters this mount's implementation.
    Serial,
}

/// Portable settings written by `Filesystem::init` and then frozen by the shim.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Config {
    options: VolumeOptions,
    pub limits: MountLimits,
    pub geometry: Option<VolumeGeometry>,
    pub capabilities: FilesystemCapabilities,
}

impl Config {
    /// The original caller requirements. Negotiation does not change them.
    #[must_use]
    pub const fn options(&self) -> &VolumeOptions {
        &self.options
    }

    pub(crate) fn draft(options: VolumeOptions) -> Self {
        Self {
            options,
            limits: MountLimits::default(),
            geometry: None,
            capabilities: FilesystemCapabilities::default(),
        }
    }

    pub(crate) fn validate(&self, original: VolumeOptions) -> Result<(), &'static str> {
        if self.options != original {
            return Err("init replaced the caller's volume options");
        }
        let geometry = self
            .geometry
            .as_ref()
            .ok_or("volume geometry is required")?;
        if !geometry
            .allocation_unit_bytes
            .get()
            .is_multiple_of(geometry.sector_bytes.get())
        {
            return Err("allocation unit must be a multiple of the logical sector size");
        }
        if geometry.max_name_bytes.get() > PORTABLE_NAME_MAX_BYTES {
            return Err("name limit exceeds 255 UTF-8 bytes");
        }
        if geometry
            .label
            .as_ref()
            .is_some_and(|label| label.contains('\0'))
        {
            return Err("volume label contains NUL");
        }
        if !self.limits.fits(MountLimits::default()) {
            return Err("init increased a library resource limit");
        }
        if self.capabilities.write_support == WriteSupport::ReadOnly
            && self.capabilities.allocation_edit
        {
            return Err("read-only capability cannot edit allocation");
        }
        Ok(())
    }
}

/// Geometry fixed for the whole mount. The name limit counts UTF-8 bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VolumeGeometry {
    pub label: Option<String>,
    pub sector_bytes: NonZeroU32,
    pub allocation_unit_bytes: NonZeroU32,
    pub max_name_bytes: NonZeroU16,
}

/// Per-mount resource limits, not capacity or native queue settings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MountLimits {
    /// Maximum data length of one read or write request.
    pub request_bytes: NonZeroUsize,
    /// Retained node, handle, and directory stream references.
    pub live_refs: NonZeroUsize,
    /// Shared allowance for all active downstream directory views.
    pub view_items: NonZeroUsize,
    pub view_bytes: NonZeroUsize,
    /// Separate allowance for the native directory projection and its cursors.
    pub native_scan_items: NonZeroUsize,
    pub native_scan_bytes: NonZeroUsize,
}

impl Default for MountLimits {
    fn default() -> Self {
        const MIB: usize = 1024 * 1024;
        Self {
            request_bytes: NonZeroUsize::new(4 * MIB).unwrap(),
            live_refs: NonZeroUsize::new(16_384).unwrap(),
            view_items: NonZeroUsize::new(65_536).unwrap(),
            view_bytes: NonZeroUsize::new(32 * MIB).unwrap(),
            native_scan_items: NonZeroUsize::new(65_536).unwrap(),
            native_scan_bytes: NonZeroUsize::new(32 * MIB).unwrap(),
        }
    }
}

impl MountLimits {
    fn fits(self, upper: Self) -> bool {
        self.request_bytes <= upper.request_bytes
            && self.live_refs <= upper.live_refs
            && self.view_items <= upper.view_items
            && self.view_bytes <= upper.view_bytes
            && self.native_scan_items <= upper.native_scan_items
            && self.native_scan_bytes <= upper.native_scan_bytes
    }
}

/// What the filesystem can deliver; it does not enable native options by itself.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FilesystemCapabilities {
    pub write_support: WriteSupport,
    pub allocation_edit: bool,
    pub stable_scopes: SyncScopes,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum WriteSupport {
    #[default]
    ReadOnly,
    Atomic,
    AtomicWithPreparedUnlink,
}

/// Scopes in which the implementation can return a stable sync receipt.
/// Scopes are independent; declaring data and metadata does not also declare data-only.
/// The default is an empty set.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SyncScopes(u8);

impl SyncScopes {
    pub const FILE_DATA: Self = Self(1 << 0);
    pub const FILE_DATA_AND_METADATA: Self = Self(1 << 1);
    pub const DIRECTORY: Self = Self(1 << 2);
    pub const VOLUME: Self = Self(1 << 3);

    #[must_use]
    pub const fn contains(self, scopes: Self) -> bool {
        self.0 & scopes.0 == scopes.0
    }
}

impl std::ops::BitOr for SyncScopes {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}
