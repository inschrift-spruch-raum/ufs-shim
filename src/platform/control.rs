use std::{path::Path, sync::Arc};

#[cfg(all(target_os = "linux", feature = "platform-fuser"))]
use super::fuser::Fuser;

#[cfg(all(windows, feature = "platform-dokan"))]
use super::dokan::Dokan;
#[cfg(all(windows, feature = "platform-winfsp"))]
use super::winfsp::WinFsp;

use crate::session::Session;
use crate::{AccessMode, Config, DurabilityRequirement, Filesystem, SyncScopes, WriteSupport};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PlatformKind {
    WinFsp,
    Dokan,
    Fuser,
}

impl PlatformKind {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::WinFsp => "WinFsp",
            Self::Dokan => "Dokan",
            Self::Fuser => "fuser",
        }
    }

    pub(crate) fn check_requirements(self, config: &Config) -> Result<(), PlatformError> {
        if config.options().mode == AccessMode::ReadWrite {
            let caps = config.capabilities;
            let writable = match self {
                Self::Fuser => caps.write_support != WriteSupport::ReadOnly,
                Self::WinFsp | Self::Dokan => {
                    caps.write_support == WriteSupport::AtomicWithPreparedUnlink
                        && caps.allocation_edit
                }
            };
            if !writable {
                return Err(PlatformError::Incompatible(
                    "required write semantics are not supported",
                ));
            }
        }
        if config.options().durability == DurabilityRequirement::RequireStable {
            let extra = match self {
                Self::WinFsp => SyncScopes::VOLUME,
                Self::Dokan => SyncScopes::default(),
                Self::Fuser => SyncScopes::FILE_DATA | SyncScopes::DIRECTORY,
            };
            let required = SyncScopes::FILE_DATA_AND_METADATA | extra;
            if !config.capabilities.stable_scopes.contains(required) {
                return Err(PlatformError::Incompatible(
                    "required stable sync scopes are not supported",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NativeBindPhase {
    OnBind,
    #[cfg(any(
        all(target_os = "linux", feature = "platform-fuser"),
        all(windows, feature = "platform-dokan")
    ))]
    OnStart,
}

/// Confirmed retirement. A reason is present only on an abnormal disconnect.
pub(crate) type NativeExit = Option<String>;

#[derive(Debug)]
pub(crate) enum PlatformError {
    Unavailable(String),
    Incompatible(&'static str),
    Failed(String),
    /// Definite rejection; the native mount continues serving.
    #[cfg(all(target_os = "linux", feature = "platform-fuser"))]
    StopRejected(String),
    #[cfg(any(
        all(target_os = "linux", feature = "platform-fuser"),
        all(windows, feature = "platform-dokan")
    ))]
    CleanupPending(String),
}

impl PlatformError {
    pub(crate) const fn can_skip_candidate(&self) -> bool {
        matches!(self, Self::Unavailable(_) | Self::Incompatible(_))
    }

    pub(crate) const fn is_stop_rejected(&self) -> bool {
        match self {
            #[cfg(all(target_os = "linux", feature = "platform-fuser"))]
            Self::StopRejected(_) => true,
            _ => false,
        }
    }

    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Unavailable(message) | Self::Failed(message) => message,
            #[cfg(all(target_os = "linux", feature = "platform-fuser"))]
            Self::StopRejected(message) => message,
            #[cfg(any(
                all(target_os = "linux", feature = "platform-fuser"),
                all(windows, feature = "platform-dokan")
            ))]
            Self::CleanupPending(message) => message,
            Self::Incompatible(message) => message.into(),
        }
    }
}

/// Control-plane calls; native owners still dispatch data operations with a
/// concrete filesystem type. An owner is only created by a compiled adapter.
pub(crate) trait NativeOwner: Send {
    /// Check target shape without acquiring a native mount point.
    fn check_target(&self, target: &Path) -> Result<NativeBindPhase, PlatformError>;
    fn bind(&mut self, target: &Path) -> Result<(), PlatformError>;
    fn start(&mut self) -> Result<(), PlatformError>;
    /// Request a stop, without conflating acceptance and retirement.
    fn request_stop(&mut self) -> Result<(), PlatformError>;
    /// Nonblocking check that the owner and binding have retired or never started.
    fn exited(&mut self) -> bool;
    /// Errors retain ownership, so stop or wait can be retried.
    fn wait_exit(&mut self) -> Result<NativeExit, PlatformError>;
    /// Hand cleanup to the native owner without blocking the dropping thread.
    fn abandon(self: Box<Self>);
}

// Only the Dokan owner retains a single-consumer exit receiver.
#[cfg(all(windows, feature = "platform-dokan"))]
pub(crate) type Platform = Box<dyn NativeOwner>;
#[cfg(not(all(windows, feature = "platform-dokan")))]
pub(crate) type Platform = Box<dyn NativeOwner + Sync>;

pub(crate) fn prepare<F: Filesystem>(
    kind: PlatformKind, session: &Arc<Session<F>>,
) -> Result<Platform, PlatformError> {
    match kind {
        #[cfg(all(target_os = "linux", feature = "platform-fuser"))]
        PlatformKind::Fuser => {
            Fuser::prepare(Arc::clone(session)).map(|owner| Box::new(owner) as Platform)
        }
        #[cfg(all(windows, feature = "platform-winfsp"))]
        PlatformKind::WinFsp => {
            WinFsp::prepare(Arc::clone(session)).map(|owner| Box::new(owner) as Platform)
        }
        #[cfg(all(windows, feature = "platform-dokan"))]
        PlatformKind::Dokan => {
            Dokan::prepare(Arc::clone(session)).map(|owner| Box::new(owner) as Platform)
        }
        _ => {
            let _ = session;
            Err(PlatformError::Unavailable(
                "native adapter is not compiled in".into(),
            ))
        }
    }
}

#[cfg(test)]
mod test_owner;
#[cfg(test)]
pub(crate) use test_owner::test_owner;
