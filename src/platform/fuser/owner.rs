use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::FileTypeExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use crate::Filesystem;
use crate::platform::{NativeBindPhase, NativeExit, NativeOwner, PlatformError};
use crate::session::Session;

use super::adapter::Adapter;
use super::binding::{Attachment, Binding};
use super::wire;

pub(crate) struct Fuser<F> {
    session: Arc<Session<F>>,
    target: Option<PathBuf>,
    binding: Option<Binding>,
    stopper: Option<fuser::SessionUnmounter>,
    worker: Option<JoinHandle<io::Result<()>>>,
    worker_exit: Option<NativeExit>,
    stop_accepted: bool,
    stop_blocked: bool,
}

impl<F: Filesystem> Fuser<F> {
    pub(in crate::platform) fn prepare(session: Arc<Session<F>>) -> Result<Self, PlatformError> {
        match fs::metadata("/dev/fuse") {
            Ok(device) if device.file_type().is_char_device() => {}
            Ok(_) => {
                return Err(PlatformError::Incompatible(
                    "/dev/fuse is not a character device",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(PlatformError::Unavailable(
                    "/dev/fuse is not present".into(),
                ));
            }
            Err(error) => return Err(PlatformError::Failed(format!("inspect /dev/fuse: {error}"))),
        }
        Ok(Self {
            session,
            target: None,
            binding: None,
            stopper: None,
            worker: None,
            worker_exit: None,
            stop_accepted: false,
            stop_blocked: false,
        })
    }
}

impl<F: Filesystem> NativeOwner for Fuser<F> {
    fn check_target(&self, target: &Path) -> Result<NativeBindPhase, PlatformError> {
        if !target.is_absolute() || target.as_os_str().as_encoded_bytes().contains(&0) {
            return Err(PlatformError::Incompatible(
                "FUSE requires an absolute local directory path",
            ));
        }
        Ok(NativeBindPhase::OnStart)
    }

    fn bind(&mut self, target: &Path) -> Result<(), PlatformError> {
        self.target = Some(target.into());
        Ok(())
    }

    fn start(&mut self) -> Result<(), PlatformError> {
        let target = self
            .target
            .as_deref()
            .ok_or_else(|| failed("start FUSE", "no bound target"))?;
        let binding =
            Binding::prepare(target).map_err(|e| failed("prepare FUSE mount point", e))?;
        let options = wire::options(self.session.config(), binding.source.clone());
        let native_target = binding.target.clone();
        // Record the binding intent before fuser can attach. A failed handshake
        // may leave an attachment even though there is no Session to return.
        self.binding = Some(binding);
        // SAFETY: geteuid has no pointer parameters or other caller preconditions.
        let uid = unsafe { libc::geteuid() };
        let adapter = Adapter::new(Arc::clone(&self.session), uid)
            .map_err(|e| failed("allocate FUSE session tables", e))?;
        let mut native = fuser::Session::new(adapter, &native_target, &options)
            .map_err(|e| failed("mount and negotiate FUSE INIT", e))?;
        self.stopper = Some(native.unmount_callable());
        match self.attachment()? {
            Attachment::Present {
                sole_at_target: true,
                ..
            } => {}
            _ => {
                return Err(failed(
                    "verify FUSE mount",
                    "original mount is not visible at its target",
                ));
            }
        }
        self.session
            .mark_ready()
            .map_err(|e| failed("enable FUSE application requests", e))?;
        let session = Arc::clone(&self.session);
        self.worker = Some(
            thread::Builder::new()
                .name("ufs-fuser-session".into())
                .spawn(move || {
                    let result = native.run();
                    session.close_application_gate();
                    result
                })
                .map_err(|e| failed("start FUSE request loop", e))?,
        );
        Ok(())
    }

    fn request_stop(&mut self) -> Result<(), PlatformError> {
        let attachment = self.attachment()?;
        let Attachment::Present { id, sole_at_target } = attachment else {
            return Ok(());
        };
        // A native path-based unmount would be unsafe if the mount was moved or
        // covered. Keep ownership; a later stop can recheck the original identity.
        if !sole_at_target {
            return Err(PlatformError::StopRejected(
                "original FUSE mount was moved or obscured".into(),
            ));
        }
        let result = if let Some(mut stop) = self.stopper.take() {
            stop.unmount()
        } else {
            self.binding
                .as_mut()
                .expect("observed an attachment")
                .detach_exact(id)
        };
        // In the pinned fuser, even an error consumes its internal Mount. Only
        // the observation below can establish that the attachment actually left.
        self.stop_blocked = true;
        if self.attachment()? == Attachment::Gone {
            self.stop_accepted = true;
            self.stop_blocked = false;
            return Ok(());
        }
        let reason = result.err().map_or_else(
            || "mount table still contains the original attachment".into(),
            |e| e.to_string(),
        );
        Err(PlatformError::CleanupPending(format!(
            "FUSE detach unconfirmed: {reason}"
        )))
    }

    fn exited(&mut self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
            && matches!(self.attachment(), Ok(Attachment::Gone))
    }

    fn wait_exit(&mut self) -> Result<NativeExit, PlatformError> {
        if self.stop_blocked
            && self.attachment()? != Attachment::Gone
            && self
                .worker
                .as_ref()
                .is_some_and(|worker| !worker.is_finished())
        {
            return Err(PlatformError::CleanupPending(
                "FUSE stop was not confirmed; retry unmount before waiting".into(),
            ));
        }
        if let Some(worker) = self.worker.take() {
            self.worker_exit = Some(match worker.join() {
                Ok(Ok(())) if self.stop_accepted => None,
                Ok(Ok(())) => Some("FUSE session exited without a local stop request".into()),
                Ok(Err(error)) => Some(error.to_string()),
                Err(_) => Some("FUSE request owner panicked".into()),
            });
        }
        if self.attachment()? != Attachment::Gone {
            return Err(PlatformError::CleanupPending(
                "FUSE loop exited but its mount is still attached".into(),
            ));
        }
        Ok(self.worker_exit.take().flatten())
    }

    fn abandon(mut self: Box<Self>) {
        if self.binding.is_none() {
            return;
        }
        // Never join or invoke native unmount on Mount::drop's calling thread.
        // The running fuser Session itself owns its adapter until the loop ends.
        if let Err(error) = thread::Builder::new()
            .name("ufs-fuser-retire".into())
            .spawn(move || {
                if let Err(error) = self.request_stop() {
                    let _ = writeln!(
                        io::stderr().lock(),
                        "ufs: FUSE stop after Drop not confirmed: {}",
                        error.into_message()
                    );
                }
            })
        {
            let _ = writeln!(
                io::stderr().lock(),
                "ufs: could not schedule FUSE stop after Drop: {error}"
            );
        }
    }
}

impl<F: Filesystem> Fuser<F> {
    fn attachment(&mut self) -> Result<Attachment, PlatformError> {
        self.binding
            .as_mut()
            .map(Binding::probe)
            .transpose()
            .map(|value| value.unwrap_or(Attachment::Gone))
            .map_err(|e| {
                PlatformError::CleanupPending(format!(
                    "cannot verify original FUSE attachment: {e}"
                ))
            })
    }
}

fn failed(stage: &str, error: impl std::fmt::Display) -> PlatformError {
    PlatformError::Failed(format!("{stage}: {error}"))
}
