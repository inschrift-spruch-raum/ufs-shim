#[cfg(all(
    windows,
    any(feature = "platform-winfsp", feature = "platform-dokan"),
    not(all(target_arch = "x86_64", target_env = "msvc"))
))]
compile_error!("ufs Windows native features currently require x86_64-pc-windows-msvc");

mod control;
#[cfg(all(windows, feature = "platform-dokan"))]
mod dokan;
#[cfg(all(target_os = "linux", feature = "platform-fuser"))]
mod fuser;
#[cfg(all(windows, feature = "platform-winfsp"))]
mod winfsp;

#[cfg(all(windows, any(feature = "platform-winfsp", feature = "platform-dokan")))]
mod windows;

#[cfg(test)]
pub(crate) use control::test_owner;
pub(crate) use control::{NativeBindPhase, Platform, PlatformError, PlatformKind, prepare};
#[cfg(any(
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
))]
pub(crate) use control::{NativeExit, NativeOwner};
