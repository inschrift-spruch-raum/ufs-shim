mod dispatch;

pub(crate) use dispatch::Session;
#[cfg(any(
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
))]
pub(crate) use dispatch::{Request, Reservation};
