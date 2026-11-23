use super::{NativeBindPhase, NativeExit, NativeOwner, Platform, PlatformError, Session};
use crate::Filesystem;
use std::{path::Path, sync::Arc};

pub(crate) fn test_owner<F: Filesystem>(
    session: Arc<Session<F>>, phase: NativeBindPhase,
    action: impl Fn(&'static str) -> Result<(), PlatformError> + Send + Sync + 'static,
) -> Platform {
    Box::new(TestOwner {
        phase,
        session,
        action,
    })
}

struct TestOwner<F, Action> {
    phase: NativeBindPhase,
    session: Arc<Session<F>>,
    action: Action,
}

impl<F, Action> NativeOwner for TestOwner<F, Action>
where
    F: Filesystem,
    Action: Fn(&'static str) -> Result<(), PlatformError> + Send,
{
    fn check_target(&self, _: &Path) -> Result<NativeBindPhase, PlatformError> {
        (self.action)("check")?;
        Ok(self.phase)
    }

    fn bind(&mut self, _: &Path) -> Result<(), PlatformError> {
        (self.action)("bind")
    }

    fn start(&mut self) -> Result<(), PlatformError> {
        (self.action)("start")?;
        self.session
            .mark_ready()
            .map_err(|e| PlatformError::Failed(e.to_string()))
    }

    fn request_stop(&mut self) -> Result<(), PlatformError> {
        (self.action)("stop")
    }

    fn exited(&mut self) -> bool {
        (self.action)("exited").is_ok()
    }

    fn wait_exit(&mut self) -> Result<NativeExit, PlatformError> {
        (self.action)("wait")?;
        Ok(None)
    }

    fn abandon(self: Box<Self>) {
        let _ = (self.action)("abandon");
    }
}
