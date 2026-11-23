//! Trusted runtime binding to the pinned Dokan 2.3 ABI. The module is pinned
//! by API until process exit, independently of the process init reference count.

use std::ffi::{CStr, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use ::windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use ::windows::core::w;
use dokan_sys::{DOKAN_HANDLE, PDOKAN_FILE_INFO, PDOKAN_HANDLE, PDOKAN_OPERATIONS, PDOKAN_OPTIONS};
use winapi::shared::{minwindef::BOOL, ntdef::HANDLE};

use crate::platform::PlatformError;
use crate::platform::windows::loader::{Module, RawExport, require_driver};

use super::table::lock;

static API: OnceLock<Api> = OnceLock::new();
static LOADING: Mutex<()> = Mutex::new(());
static USERS: Mutex<usize> = Mutex::new(0);

pub(super) fn load() -> Result<(), PlatformError> {
    if API.get().is_none() {
        let _loading = lock(&LOADING);
        if API.get().is_none() {
            let mut units = [0_u16; 512];
            // SAFETY: GetSystemDirectoryW writes within the supplied buffer.
            let n = unsafe { GetSystemDirectoryW(Some(&mut units)) } as usize;
            if n == 0 || n >= units.len() {
                return Err(PlatformError::Failed(
                    "cannot resolve Windows System32".into(),
                ));
            }
            let dll = PathBuf::from(OsString::from_wide(&units[..n])).join("dokan2.dll");
            let module = Module::open(&dll, "Dokan")?;
            // SAFETY: DokanVersion uses this signature in the pinned ABI.
            let version: unsafe extern "system" fn() -> u32 =
                unsafe { std::mem::transmute(module.symbol(c"DokanVersion")?) };
            let api = Api::load(module)?;
            if !compatible(unsafe { version() }) {
                return Err(PlatformError::Incompatible("requires a Dokan 2.3 DLL"));
            }
            let _ = API.set(api);
        }
    }
    let version = unsafe { driver_version() };
    if version == 0 {
        require_driver(w!("Dokan2"), "Dokan")?;
        return Err(PlatformError::Failed(
            "Dokan is registered, but its active driver ABI could not be read".into(),
        ));
    }
    // Native Dokan 2.3 product version is 230/231; FSCTL_EVENT_DRIVER_VERSION
    // uses sys/public.h DOKAN_DRIVER_VERSION, which is a separate ABI.
    if version != 0x0190 {
        return Err(PlatformError::Incompatible(
            "requires Dokan driver protocol 0x0190",
        ));
    }
    Ok(())
}

fn compatible(version: u32) -> bool {
    (230..240).contains(&version)
}

pub(super) struct Lease;
impl Lease {
    pub(super) fn acquire() -> Result<Self, PlatformError> {
        let mut users = lock(&USERS);
        let count = users
            .checked_add(1)
            .ok_or_else(|| PlatformError::Failed("Dokan process init counter exhausted".into()))?;
        if *users == 0 {
            dokan::init();
        }
        *users = count;
        Ok(Self)
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let mut users = lock(&USERS);
        *users -= 1;
        if *users == 0 {
            dokan::shutdown();
        }
    }
}

macro_rules! runtime {
    ($(fn $name:ident = $export:literal ($($arg:ident: $ty:ty),*) $(-> $out:ty)?;)*) => {
        struct Api {
            _module: Module,
            $($name: unsafe extern "system" fn($($ty),*) $(-> $out)?,)*
        }
        impl Api {
            fn load(module: Module) -> Result<Self, PlatformError> {
                Ok(Self {
                    $($name: {
                        let symbol = CStr::from_bytes_with_nul(concat!($export, "\0").as_bytes()).unwrap();
                        // SAFETY: functions use the pinned dokan-sys ABI.
                        unsafe { std::mem::transmute::<RawExport, unsafe extern "system" fn($($ty),*) $(-> $out)?>(module.symbol(symbol)?) }
                    },)*
                    _module: module,
                })
            }
        }
        $(pub(super) unsafe fn $name($($arg: $ty),*) $(-> $out)? {
            let call = API.get().expect("Dokan preflight before use").$name;
            unsafe { call($($arg),*) }
        })*
    };
}
runtime! {
    fn init = "DokanInit"();
    fn shutdown = "DokanShutdown"();
    fn driver_version = "DokanDriverVersion"() -> u32;
    fn create = "DokanCreateFileSystem"(options: PDOKAN_OPTIONS, operations: PDOKAN_OPERATIONS, instance: PDOKAN_HANDLE) -> i32;
    fn wait_closed = "DokanWaitForFileSystemClosed"(instance: DOKAN_HANDLE, ms: u32) -> u32;
    fn close = "DokanCloseHandle"(instance: DOKAN_HANDLE);
    fn remove_mount_point = "DokanRemoveMountPoint"(point: *const u16) -> BOOL;
    fn requester_token = "DokanOpenRequestorToken"(info: PDOKAN_FILE_INFO) -> HANDLE;
}

// Satisfy the pinned wrapper's ordinary extern declarations for init/shutdown.
// Everything instance-specific goes through the checked private ABI above.
#[unsafe(export_name = "DokanInit")]
unsafe extern "system" fn wrapper_init() {
    unsafe { init() }
}
#[unsafe(export_name = "DokanShutdown")]
unsafe extern "system" fn wrapper_shutdown() {
    unsafe { shutdown() }
}
