use std::ffi::OsString;
use std::fs::OpenOptions;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Component, Path, Prefix};
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ::windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use ::windows::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES};
use dokan::{FileSystemMountError, MountFlags};
use dokan_sys::{
    DOKAN_HANDLE, DOKAN_OPTIONS, DOKAN_SUCCESS, DOKAN_VERSION, VOLUME_SECURITY_DESCRIPTOR_MAX_SIZE,
};
use widestring::{U16CStr, U16CString};

use crate::platform::windows::security::PrivateSecurity;
use crate::platform::{NativeBindPhase, NativeExit, NativeOwner, PlatformError};
use crate::session::Session;
use crate::{AccessMode, DispatchPolicy, Filesystem};

use super::{bridge, context::Context, link};

type Ack = mpsc::SyncSender<Result<(), PlatformError>>;

pub(crate) struct Dokan<F: Filesystem> {
    session: Arc<Session<F>>,
    security: Option<PrivateSecurity>,
    point: Option<U16CString>,
    commands: Option<mpsc::Sender<Option<Ack>>>,
    exits: Option<mpsc::Receiver<Result<NativeExit, PlatformError>>>,
    worker: Option<JoinHandle<()>>,
    stop_unconfirmed: bool,
}

impl<F: Filesystem> Dokan<F> {
    pub(crate) fn prepare(session: Arc<Session<F>>) -> Result<Self, PlatformError> {
        link::load()?;
        let security =
            PrivateSecurity::for_process().map_err(|e| failed("Dokan security descriptor", e))?;
        if security.bytes().len() > VOLUME_SECURITY_DESCRIPTOR_MAX_SIZE {
            return Err(PlatformError::Incompatible(
                "Dokan volume security descriptor is too large",
            ));
        }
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
                "Dokan volume label exceeds 32 UTF-16 units",
            ));
        }
        Ok(Self {
            session,
            security: Some(security),
            point: None,
            commands: None,
            exits: None,
            worker: None,
            stop_unconfirmed: false,
        })
    }
}

impl<F: Filesystem> NativeOwner for Dokan<F> {
    fn check_target(&self, target: &Path) -> Result<NativeBindPhase, PlatformError> {
        mount_point(target)?;
        Ok(NativeBindPhase::OnStart)
    }

    fn bind(&mut self, target: &Path) -> Result<(), PlatformError> {
        self.point = Some(mount_point(target)?);
        Ok(())
    }

    fn start(&mut self) -> Result<(), PlatformError> {
        let point = self
            .point
            .take()
            .ok_or_else(|| failed("start Dokan", "target not bound"))?;
        let security = self
            .security
            .take()
            .ok_or_else(|| failed("start Dokan", "session was already started"))?;
        let session = Arc::clone(&self.session);
        let (control, commands) = mpsc::channel();
        let (exit, exits) = mpsc::channel();
        let (started, startup) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("ufs-dokan-owner".into())
            .spawn(move || {
                let outcome = run_instance(&session, security, &point, &commands, &started, &exit);
                let _ = exit.send(Ok(outcome));
            })
            .map_err(|e| failed("start Dokan owner thread", e))?;
        self.commands = Some(control);
        self.exits = Some(exits);
        self.worker = Some(thread);
        startup
            .recv()
            .map_err(|e| failed("Dokan startup handshake", e))?
    }

    fn request_stop(&mut self) -> Result<(), PlatformError> {
        let Some(control) = self.commands.as_ref() else {
            return Ok(());
        };
        let (tx, rx) = mpsc::sync_channel(1);
        // Closing the channel is not proof of closure, but this owner is no
        // longer taking commands. Wait still has to collect its exit report.
        if control.send(Some(tx)).is_err() {
            return Ok(());
        }
        let result = rx.recv().unwrap_or(Ok(()));
        self.stop_unconfirmed = result.is_err();
        result
    }

    fn exited(&mut self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    fn wait_exit(&mut self) -> Result<NativeExit, PlatformError> {
        if self.stop_unconfirmed && !self.exited() {
            return Err(PlatformError::CleanupPending(
                "Dokan stop has not been confirmed; retry unmount or wait for driver exit".into(),
            ));
        }
        let Some(exits) = self.exits.as_ref() else {
            return Ok(None);
        };
        let exit = exits.recv().map_err(|e| {
            PlatformError::CleanupPending(format!("Dokan owner lost its exit report: {e}"))
        })??;
        self.exits = None;
        if let Some(thread) = self.worker.take() {
            let _ = thread.join();
        }
        Ok(exit)
    }

    fn abandon(self: Box<Self>) {
        if let Some(control) = self.commands {
            // The owner keeps the handler, module and init lease through native
            // exit. Neither unmount nor waiting runs on the dropping thread.
            let _ = control.send(None);
        }
    }
}

fn run_instance<F: Filesystem>(
    session: &Session<F>, security: PrivateSecurity, point: &U16CStr,
    commands: &mpsc::Receiver<Option<Ack>>, startup: &Ack,
    exits: &mpsc::Sender<Result<NativeExit, PlatformError>>,
) -> NativeExit {
    let _lease = match link::Lease::acquire() {
        Ok(lease) => lease,
        Err(error) => {
            let _ = startup.send(Err(error));
            return None;
        }
    };
    let context = Context::new(session, security);
    let mut options = options(&context, point);
    let mut ops = bridge::operations::<F>();
    let mut instance: DOKAN_HANDLE = std::ptr::null_mut();
    // SAFETY: options, operations and handler have fixed addresses until after
    // close has joined native workers. The returned handle stays on this thread.
    let result =
        unsafe { link::create(&raw mut options, (&raw mut ops).cast(), &raw mut instance) };
    if result != DOKAN_SUCCESS {
        let reason = if (-7..=-1).contains(&result) {
            // FileSystemMountError::from assumes one of these seven values.
            FileSystemMountError::from(result).to_string()
        } else {
            format!("unknown native status {result}")
        };
        let _ = startup.send(Err(failed("DokanCreateFileSystem", reason)));
        return None;
    }
    let result = confirm_dispatch(&context, point, instance);
    let ready = result.is_ok();
    let ack = startup.send(result);
    let mut stopping = false;
    if !ready || ack.is_err() {
        session.close_application_gate();
        stopping = remove(point).is_ok();
    }
    let mut reported_wait_failure = false;
    loop {
        // A bounded wait multiplexes the instance closure and owner messages.
        // No table lock or downstream dispatch permit is held during this wait.
        match unsafe { link::wait_closed(instance, 50) } {
            status if status == WAIT_OBJECT_0.0 && !instance.is_null() => break,
            status if status == WAIT_TIMEOUT.0 => reported_wait_failure = false,
            status => {
                if !reported_wait_failure {
                    let _ = exits.send(Err(PlatformError::CleanupPending(format!(
                        "Dokan native close is unconfirmed, wait returned {status:#x}"
                    ))));
                    reported_wait_failure = true;
                }
                // A bad handle must not turn a failed wait into a busy loop or a
                // teardown. Keep all callback storage and allow another stop.
                let retry = std::time::Duration::from_millis(250);
                match commands.recv_timeout(retry) {
                    Ok(ack) => handle_stop(ack, point, &mut stopping),
                    Err(mpsc::RecvTimeoutError::Disconnected) => thread::park_timeout(retry),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
        }
        while let Ok(ack) = commands.try_recv() {
            handle_stop(ack, point, &mut stopping);
        }
    }
    session.close_application_gate();
    // SAFETY: the native close event has signalled. This retires the handle and
    // joins/cleans up native workers while their borrowed callback storage lives.
    unsafe { link::close(instance) };
    if stopping {
        None
    } else {
        Some("Dokan instance closed without a requested stop".into())
    }
}

fn confirm_dispatch<F: Filesystem>(
    context: &Context<'_, F>, point: &U16CStr, instance: DOKAN_HANDLE,
) -> Result<(), PlatformError> {
    if instance.is_null() || !context.native_mounted.load(Ordering::Acquire) {
        return Err(failed(
            "Dokan mount",
            "native Mounted callback was not observed",
        ));
    }
    // Mounted does not imply a worker has entered IOCTL_EVENT_WAIT. Before
    // it does, Dokan can report an open as successful without a file context.
    // Witness a real callback from this instance with a non-mutating root
    // open. Its result is not evidence; the application gate is still closed.
    let mut units = point.as_slice().to_vec();
    let separator = std::path::MAIN_SEPARATOR as u16;
    if !units.ends_with(&[separator]) {
        units.push(separator);
    }
    let root = OsString::from_wide(&units);
    let mut probe = OpenOptions::new();
    probe
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !context.native_dispatch.load(Ordering::Acquire) {
        let _ = probe.open(&root);
        if context.native_dispatch.load(Ordering::Acquire) {
            break;
        }
        if Instant::now() >= deadline {
            return Err(failed("Dokan mount", "no native callback after Mounted"));
        }
        // SAFETY: the owner has a non-null handle from DokanCreateFileSystem.
        if unsafe { link::wait_closed(instance, 10) } != WAIT_TIMEOUT.0 {
            return Err(failed(
                "Dokan mount",
                "native instance stopped or wait failed at startup",
            ));
        }
    }
    context
        .session
        .mark_ready()
        .map_err(|error| failed("Dokan mount", error))
}

fn handle_stop(ack: Option<Ack>, point: &U16CStr, stopping: &mut bool) {
    let result = if *stopping { Ok(()) } else { remove(point) };
    *stopping |= result.is_ok();
    if let Some(ack) = ack {
        let _ = ack.send(result);
    }
}

fn remove(point: &U16CStr) -> Result<(), PlatformError> {
    // SAFETY: the native point is a live terminated string. FALSE from this
    // API does not distinguish failure before and after sending the stop IRP.
    if unsafe { link::remove_mount_point(point.as_ptr()) } != 0 {
        return Ok(());
    }
    Err(PlatformError::CleanupPending(
        "DokanRemoveMountPoint returned FALSE without a definite stop result".into(),
    ))
}

fn options<F: Filesystem>(context: &Context<'_, F>, point: &U16CStr) -> DOKAN_OPTIONS {
    let config = context.session.config();
    let geometry = context.geometry();
    let mut flags = MountFlags::CURRENT_SESSION | MountFlags::CASE_SENSITIVE;
    if config.options().mode == AccessMode::ReadOnly {
        flags |= MountFlags::WRITE_PROTECT;
    }
    let bytes = context.security.bytes();
    let mut descriptor = [0_i8; VOLUME_SECURITY_DESCRIPTOR_MAX_SIZE];
    for (dst, src) in descriptor.iter_mut().zip(bytes) {
        *dst = i8::from_ne_bytes([*src]);
    }
    DOKAN_OPTIONS {
        Version: u16::try_from(DOKAN_VERSION).expect("pinned Dokan ABI version fits in a WORD"),
        SingleThread: u8::from(config.options().dispatch == DispatchPolicy::Serial),
        Options: flags.bits(),
        GlobalContext: std::ptr::from_ref(context) as u64,
        MountPoint: point.as_ptr(),
        UNCName: std::ptr::null(),
        Timeout: 30_000,
        AllocationUnitSize: geometry.allocation_unit_bytes.get(),
        SectorSize: geometry.sector_bytes.get(),
        VolumeSecurityDescriptorLength: context.security.byte_len(),
        VolumeSecurityDescriptor: descriptor,
    }
}

fn mount_point(path: &Path) -> Result<U16CString, PlatformError> {
    let mut components = path.components();
    let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) =
        (components.next(), components.next())
    else {
        return Err(PlatformError::Incompatible(
            "Dokan requires a local absolute mount point",
        ));
    };
    let point = match prefix.kind() {
        Prefix::Disk(d) | Prefix::VerbatimDisk(d) if components.next().is_none() => {
            U16CString::from_vec(vec![u16::from(d), u16::from(b':')])
        }
        Prefix::Disk(_) => U16CString::from_vec(
            path.as_os_str()
                .encode_wide()
                .map(|u| {
                    if u == u16::from(b'/') {
                        u16::from(b'\\')
                    } else {
                        u
                    }
                })
                .collect::<Vec<_>>(),
        ),
        _ => {
            return Err(PlatformError::Incompatible(
                "Dokan requires a DOS drive letter or directory path",
            ));
        }
    }
    .map_err(|_| PlatformError::Incompatible("Dokan mount path contains NUL"))?;
    if point.len() >= 260 {
        return Err(PlatformError::Incompatible(
            "Dokan mount path exceeds MAX_PATH",
        ));
    }
    Ok(point)
}

fn failed(stage: &str, message: impl std::fmt::Display) -> PlatformError {
    PlatformError::Failed(format!("{stage}: {message}"))
}
