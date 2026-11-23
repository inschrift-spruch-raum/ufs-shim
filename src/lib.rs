//! Portable userspace filesystem interface.
//!
//! Implement [`Filesystem`] on your storage. [`Mount`] negotiates [`Config`]
//! once from [`VolumeOptions`], then binds, serves, and retires each native
//! session. The same `Mount` can bind again only after confirmed retirement.
//!
//! Cargo features select the compiled candidates: `platform-fuser` for
//! Linux and `platform-winfsp` and/or `platform-dokan` for Windows x86-64
//! MSVC. With both Windows features the shim prefers `WinFsp`. Only a definite
//! pre-attempt exclusion permits trying another candidate. The default build
//! includes no native candidate.
//!
//! The downstream owns naming, authorization, object lifetime, and durability.
//! A successful wait is not a storage barrier. [`DurabilityRequirement::RequireStable`]
//! requires real backing-storage barriers for the scopes offered by the platform.

mod config;
mod filesystem;
mod mount;
mod platform;
mod session;

#[cfg(test)]
extern crate self as ufs;
#[cfg(test)]
#[path = "../tests/support/fixtures.rs"]
mod contract_fixture;

pub use config::{
    AccessMode, Config, DispatchPolicy, DurabilityRequirement, FilesystemCapabilities, MountLimits,
    SyncScopes, VolumeGeometry, VolumeOptions, WriteSupport,
};
pub use filesystem::{
    AccessIntent, AttributePatch, Attributes, Authorization, ClientLease, CreateAttrs, CreateOwner,
    DirCursor, DirItem, DirPage, Entry, Filesystem, FsError, FsResult, Growth, KindConstraint,
    LinkId, Name, NameAt, NamespaceEdit, NamespaceResult, NodeAddress, NodeId, NodeKind, NodeSpace,
    OpenIntent, OpenMode, OpenOutcome, Opened, PosixAttrs, PosixAttrsPatch, PreparedUnlink,
    ReadOutcome, ReplacePolicy, RequestClass, RequestContext, RequestIdentity, ScanBudget,
    SharePolicy, ShareRights, SizeUpdate, SpaceInfo, StartedScan, SyncLevel, SyncReceipt,
    SyncTarget, Target, TimeUpdate, Times, TimesPatch, WindowsAttrs, WindowsAttrsPatch, WriteAt,
    WriteIntent, WriteOutcome,
};
pub use mount::{
    CandidateRejection, Mount, MountError, MountStage, StopReport, UnmountError, WaitError,
};
