use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};

use winfsp::host::{FileSystemHost, FineGuard, VolumeParams};

use super::context::Context;
use super::table::lock;
use crate::platform::windows::security::PrivateSecurity;
use crate::platform::{NativeBindPhase, NativeExit, NativeOwner, PlatformError};
use crate::session::Session;
use crate::{AccessMode, Filesystem, FsError, FsResult};

type Ack = mpsc::SyncSender<Result<(), PlatformError>>;

pub(super) enum Command {
    Start(Ack),
    Stop,
    Disconnected,
}

pub(crate) struct WinFsp<F: Filesystem> {
    session: Arc<Session<F>>,
    prepared: Option<(VolumeParams, PrivateSecurity)>,
    control: Option<mpsc::Sender<Command>>,
    owner: Option<JoinHandle<NativeExit>>,
}

impl<F: Filesystem> WinFsp<F> {
    pub(crate) fn prepare(session: Arc<Session<F>>) -> Result<Self, PlatformError> {
        let params = volume_params(&session)?;
        super::link::load()?;
        let security = PrivateSecurity::for_process()
            .map_err(|e| failed("create WinFsp security descriptor", e))?;
        Ok(Self {
            session,
            prepared: Some((params, security)),
            control: None,
            owner: None,
        })
    }
}

impl<F: Filesystem> NativeOwner for WinFsp<F> {
    fn check_target(&self, target: &Path) -> Result<NativeBindPhase, PlatformError> {
        native_point(target)?;
        Ok(NativeBindPhase::OnBind)
    }

    fn bind(&mut self, target: &Path) -> Result<(), PlatformError> {
        let target = native_point(target)?;
        let (params, security) = self
            .prepared
            .take()
            .ok_or_else(|| failed("bind WinFsp", "already bound"))?;
        let (tx, rx) = mpsc::channel();
        let (ack, reply) = mpsc::sync_channel(1);
        let session = Arc::clone(&self.session);
        let signals = tx.clone();
        let thread = thread::Builder::new()
            .name("ufs-winfsp-owner".into())
            .spawn(move || run(&session, security, params, &target, signals, &rx, &ack))
            .map_err(|e| failed("start WinFsp owner thread", e))?;
        self.control = Some(tx);
        self.owner = Some(thread);
        reply.recv().map_err(|e| failed("bind WinFsp", e))?
    }

    fn start(&mut self) -> Result<(), PlatformError> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.control
            .as_ref()
            .ok_or_else(|| failed("start WinFsp", "no native binding"))?
            .send(Command::Start(tx))
            .map_err(|e| failed("start WinFsp", e))?;
        rx.recv().map_err(|e| failed("start WinFsp", e))?
    }

    fn request_stop(&mut self) -> Result<(), PlatformError> {
        if let Some(control) = self.control.take() {
            // The join result, not the channel, confirms retirement.
            let _ = control.send(Command::Stop);
        }
        Ok(())
    }

    fn exited(&mut self) -> bool {
        self.owner.as_ref().is_none_or(JoinHandle::is_finished)
    }

    fn wait_exit(&mut self) -> Result<NativeExit, PlatformError> {
        match self.owner.take() {
            None => Ok(None),
            Some(thread) => Ok(thread
                .join()
                .unwrap_or_else(|_| Some("WinFsp owner thread panicked".into()))),
        }
    }

    fn abandon(mut self: Box<Self>) {
        let _ = self.request_stop();
    }
}

fn run<F: Filesystem>(
    session: &Arc<Session<F>>, security: PrivateSecurity, params: VolumeParams, target: &Path,
    signals: mpsc::Sender<Command>, commands: &mpsc::Receiver<Command>, bound: &Ack,
) -> NativeExit {
    let gate = Arc::new(Startup::new());
    let context = Context::new(Arc::clone(session), security, Arc::clone(&gate), signals);
    let mut host = match FileSystemHost::<_, FineGuard>::new(params, context) {
        Ok(host) => host,
        Err(e) => {
            let _ = bound.send(Err(failed("create WinFsp host", e)));
            return None;
        }
    };
    let binding = {
        let _bind = lock(&DRIVE_BIND);
        check_drive(target).and_then(|()| {
            host.mount(target)
                .map_err(|e| failed("bind WinFsp mount point", e))
        })
    };
    if let Err(e) = binding {
        drop(host);
        let _ = bound.send(Err(e));
        return None;
    }
    if bound.send(Ok(())).is_err() {
        return None;
    }
    let exit = match commands.recv() {
        Ok(Command::Start(reply)) => {
            let started = host
                .start()
                .map_err(|e| failed("start WinFsp dispatcher", e))
                .and_then(|()| {
                    gate.ready(session)
                        .map_err(|e| failed("publish WinFsp readiness", e))
                });
            let success = started.is_ok();
            let delivered = reply.send(started).is_ok();
            if success && delivered && matches!(commands.recv(), Ok(Command::Disconnected)) {
                Some("WinFsp dispatcher stopped unexpectedly".into())
            } else {
                None
            }
        }
        Ok(Command::Disconnected) => Some("WinFsp disconnected before startup".into()),
        Ok(Command::Stop) | Err(_) => None,
    };
    session.close_application_gate();
    gate.close();
    host.stop();
    host.unmount();
    drop(host);
    exit
}

// WinFsp uses DefineDosDevice for ordinary drive letters. It can stack
// mappings rather than reporting a collision. Keep shim binds serialized
// and check the actual DOS namespace immediately before asking it to bind.
static DRIVE_BIND: Mutex<()> = Mutex::new(());

fn check_drive(point: &Path) -> Result<(), PlatformError> {
    use ::windows::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, GetLastError,
    };
    use ::windows::Win32::Storage::FileSystem::QueryDosDeviceW;
    use ::windows::core::PCWSTR;

    let mut units = point.as_os_str().encode_wide();
    let (Some(letter), Some(colon), None) = (units.next(), units.next(), units.next()) else {
        return Ok(()); // WinFsp creates directory points with exclusive creation.
    };
    let device = [letter, colon, 0];
    let mut target = [0_u16; 512];
    // SAFETY: device is terminated and the target buffer has fixed capacity.
    let actual = unsafe { QueryDosDeviceW(PCWSTR(device.as_ptr()), Some(&mut target)) };
    if actual == 0 {
        match unsafe { GetLastError() } {
            ERROR_FILE_NOT_FOUND => return Ok(()),
            ERROR_INSUFFICIENT_BUFFER => {}
            error => return Err(failed("inspect WinFsp drive binding", error.0)),
        }
    }
    Err(failed("bind WinFsp drive", "drive letter already in use"))
}

fn native_point(path: &Path) -> Result<PathBuf, PlatformError> {
    if path.as_os_str().encode_wide().any(|unit| unit == 0) {
        return Err(PlatformError::Incompatible(
            "WinFsp mount path contains NUL",
        ));
    }
    let mut components = path.components();
    let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) =
        (components.next(), components.next())
    else {
        return Err(PlatformError::Incompatible(
            "WinFsp requires a local absolute mount point",
        ));
    };
    match prefix.kind() {
        Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) if components.next().is_none() => {
            // FspFileSystemSetMountPoint expects a drive letter without a slash.
            Ok(format!("{}:", char::from(drive)).into())
        }
        Prefix::Disk(_) | Prefix::VerbatimDisk(_) => Ok(path.to_owned()),
        _ => Err(PlatformError::Incompatible(
            "WinFsp requires a local Windows drive",
        )),
    }
}

fn volume_params<F: Filesystem>(session: &Session<F>) -> Result<VolumeParams, PlatformError> {
    let geometry = session
        .config()
        .geometry
        .as_ref()
        .expect("validated geometry");
    if geometry
        .label
        .as_ref()
        .is_some_and(|label| label.encode_utf16().count() > 32)
    {
        return Err(PlatformError::Incompatible(
            "WinFsp volume label exceeds 32 UTF-16 units",
        ));
    }
    let sector = u16::try_from(geometry.sector_bytes.get())
        .map_err(|_| PlatformError::Incompatible("sector size does not fit WinFsp"))?;
    let sectors_per_unit = u16::try_from(geometry.allocation_unit_bytes.get() / u32::from(sector))
        .map_err(|_| PlatformError::Incompatible("allocation unit does not fit WinFsp"))?;
    let mut params = VolumeParams::new();
    params.filesystem_name("ufs-shim")
        .sector_size(sector)
        .sectors_per_allocation_unit(sectors_per_unit)
        // WinFsp reports this value directly as the component length and
        // multiplies it by sizeof(WCHAR) when checking UTF-16 byte lengths.
        .max_component_length(geometry.max_name_bytes.get())
        .unicode_on_disk(true)
        .case_preserved_names(true)
        .case_sensitive_search(true)
        .persistent_acls(false)
        .read_only_volume(session.config().options().mode == AccessMode::ReadOnly)
        .post_cleanup_when_modified_only(false)
        .post_disposition_only_when_necessary(false)
        .supports_posix_unlink_rename(false)
        .directory_marker_as_next_offset(false)
        .file_info_timeout(0);
    Ok(params)
}

fn failed(stage: &str, error: impl std::fmt::Display) -> PlatformError {
    PlatformError::Failed(format!("{stage}: {error}"))
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Waiting,
    Open,
    Closed,
}

pub(super) struct Startup {
    state: Mutex<State>,
    changed: Condvar,
}

impl Startup {
    fn new() -> Self {
        Self {
            state: Mutex::new(State::Waiting),
            changed: Condvar::new(),
        }
    }

    fn ready<F: Filesystem>(&self, session: &Session<F>) -> FsResult<()> {
        let mut state = lock(&self.state);
        if *state != State::Waiting {
            return Err(FsError::Io);
        }
        session.mark_ready()?;
        *state = State::Open;
        self.changed.notify_all();
        Ok(())
    }

    pub(super) fn await_ready(&self) -> FsResult<()> {
        match *self
            .changed
            .wait_while(lock(&self.state), |s| *s == State::Waiting)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            State::Open => Ok(()),
            State::Closed => Err(FsError::Io),
            State::Waiting => unreachable!(),
        }
    }

    pub(super) fn close(&self) {
        *lock(&self.state) = State::Closed;
        self.changed.notify_all();
    }
}
