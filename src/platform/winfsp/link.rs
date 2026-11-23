//! Private MSVC link bridge for the pinned wrapper. The rlib's ordinary
//! externs resolve here instead of making the downstream PE import `WinFsp`.

use std::ffi::{CStr, OsString, c_void};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use ::windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
use ::windows::Win32::System::Registry::{
    HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6432KEY, RegGetValueW,
};
use ::windows::core::{HSTRING, PCWSTR, w};
use winfsp_sys::{
    BOOLEAN, DWORD, FSP_FILE_SYSTEM, FSP_FILE_SYSTEM_INTERFACE,
    FSP_FILE_SYSTEM_OPERATION_GUARD_STRATEGY, FSP_FSCTL_DIR_INFO, FSP_FSCTL_VOLUME_PARAMS,
    NTSTATUS, PIO_STATUS_BLOCK, PSIZE_T, PUINT32, PULONG, PVOID, PWSTR, UINT32, ULONG,
};

use crate::platform::PlatformError;
use crate::platform::windows::loader::{Module, RawExport, require_driver};

static API: OnceLock<Api> = OnceLock::new();
static LOADING: Mutex<()> = Mutex::new(());

pub(super) fn load() -> Result<(), PlatformError> {
    if API.get().is_some() {
        return Ok(());
    }
    let _loading = super::table::lock(&LOADING);
    if API.get().is_some() {
        return Ok(());
    }
    let dll = install_dir()?.join("bin").join("winfsp-x64.dll");
    let module = Module::open(&dll, "WinFsp")?;
    let dll_version = version(&module, c"FspVersion")?;
    if !compatible(dll_version) {
        return Err(PlatformError::Incompatible(
            "requires WinFsp 2.1-compatible DLL",
        ));
    }
    let ident = module.symbol(c"FspSxsIdent")?;
    // SAFETY: this export returns a terminated identifier in static DLL storage.
    let ident: unsafe extern "C" fn() -> *const u16 = unsafe { std::mem::transmute(ident) };
    let ident = unsafe { ident() };
    if ident.is_null() {
        return Err(PlatformError::Failed(
            "WinFsp did not identify its driver service".into(),
        ));
    }
    let ident = PCWSTR(ident);
    let ident = unsafe { ident.as_wide() };
    let mut units = "WinFsp".encode_utf16().collect::<Vec<_>>();
    if !ident.is_empty() {
        units.push(u16::from(b'+'));
        units.extend_from_slice(ident);
    }
    let name = HSTRING::from_wide(&units);
    require_driver(PCWSTR(name.as_ptr()), "WinFsp")?;
    let driver = version(&module, c"FspFsctlServiceVersion")?;
    if !compatible(driver) || driver != dll_version {
        return Err(PlatformError::Incompatible(
            "WinFsp driver and DLL ABI versions do not match",
        ));
    }
    let _ = API.set(Api::load(module)?);
    Ok(())
}

fn compatible(version: u32) -> bool {
    version >> 16 == 2 && version & 0xffff == 1
}

fn version(module: &Module, symbol: &CStr) -> Result<u32, PlatformError> {
    let export = module.symbol(symbol)?;
    // SAFETY: both version exports use this signature in the pinned ABI.
    let query: unsafe extern "C" fn(*mut u32) -> NTSTATUS = unsafe { std::mem::transmute(export) };
    let mut version = 0;
    let status = unsafe { query(&raw mut version) };
    if status < 0 {
        return Err(PlatformError::Failed(format!(
            "WinFsp {} failed (NTSTATUS {status:#010x})",
            symbol.to_string_lossy()
        )));
    }
    Ok(version)
}

fn install_dir() -> Result<PathBuf, PlatformError> {
    let mut path = [0_u16; 1024];
    let mut bytes =
        u32::try_from(size_of_val(&path)).expect("fixed registry buffer fits in a DWORD");
    // SAFETY: the result is bounded by the supplied size and restricted to REG_SZ.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\WinFsp"),
            w!("InstallDir"),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6432KEY,
            None,
            Some(path.as_mut_ptr().cast::<c_void>()),
            Some(&raw mut bytes),
        )
    };
    match status {
        ERROR_SUCCESS => {
            let units = path.get(..bytes as usize / 2);
            let Some((0, directory)) = units.and_then(<[u16]>::split_last) else {
                return Err(PlatformError::Incompatible(
                    "invalid WinFsp registry install path",
                ));
            };
            if !bytes.is_multiple_of(2) || directory.contains(&0) {
                return Err(PlatformError::Incompatible(
                    "invalid WinFsp registry install path",
                ));
            }
            Ok(PathBuf::from(OsString::from_wide(directory)))
        }
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Err(PlatformError::Unavailable(
            "WinFsp is not registered on this machine".into(),
        )),
        _ => Err(PlatformError::Failed(format!(
            "query WinFsp installation: {status:?}"
        ))),
    }
}

type Reparse = Option<
    unsafe extern "C" fn(*mut FSP_FILE_SYSTEM, PVOID, PWSTR, BOOLEAN, PVOID, PSIZE_T) -> NTSTATUS,
>;

macro_rules! bridge {
    ($(fn $name:ident = $export:literal ($($arg:ident: $ty:ty),*) $(-> $out:ty)?;)*) => {
        struct Api {
            _module: Module,
            $($name: unsafe extern "C" fn($($ty),*) $(-> $out)?,)*
        }
        impl Api {
            fn load(module: Module) -> Result<Self, PlatformError> {
                Ok(Self {
                    $($name: {
                        let name = CStr::from_bytes_with_nul(concat!($export, "\0").as_bytes()).unwrap();
                        // SAFETY: signatures match winfsp-sys for the version-checked DLL.
                        unsafe { std::mem::transmute::<RawExport, unsafe extern "C" fn($($ty),*) $(-> $out)?>(module.symbol(name)?) }
                    },)*
                    _module: module,
                })
            }
        }
        $(
                #[unsafe(export_name = $export)]
            unsafe extern "C" fn $name($($arg: $ty),*) $(-> $out)? {
                let call = API.get().expect("WinFsp preflight before any native calls").$name;
                // SAFETY: wrapper supplies the original ABI arguments unchanged.
                unsafe { call($($arg),*) }
            }
        )*
    };
}

bridge! {
    fn file_system_create = "FspFileSystemCreate"(device: PWSTR, params: *const FSP_FSCTL_VOLUME_PARAMS, iface: *const FSP_FILE_SYSTEM_INTERFACE, fs: *mut *mut FSP_FILE_SYSTEM) -> NTSTATUS;
    fn file_system_delete = "FspFileSystemDelete"(fs: *mut FSP_FILE_SYSTEM);
    fn file_system_set_mount_point = "FspFileSystemSetMountPoint"(fs: *mut FSP_FILE_SYSTEM, point: PWSTR) -> NTSTATUS;
    fn file_system_remove_mount_point = "FspFileSystemRemoveMountPoint"(fs: *mut FSP_FILE_SYSTEM);
    fn file_system_start_dispatcher = "FspFileSystemStartDispatcher"(fs: *mut FSP_FILE_SYSTEM, count: ULONG) -> NTSTATUS;
    fn file_system_stop_dispatcher = "FspFileSystemStopDispatcher"(fs: *mut FSP_FILE_SYSTEM);
    fn file_system_set_operation_guard_strategy_f = "FspFileSystemSetOperationGuardStrategyF"(fs: *mut FSP_FILE_SYSTEM, strategy: FSP_FILE_SYSTEM_OPERATION_GUARD_STRATEGY);
    fn file_system_add_dir_info = "FspFileSystemAddDirInfo"(info: *mut FSP_FSCTL_DIR_INFO, buffer: PVOID, length: ULONG, written: PULONG) -> BOOLEAN;
    fn file_system_find_reparse_point = "FspFileSystemFindReparsePoint"(fs: *mut FSP_FILE_SYSTEM, callback: Reparse, context: PVOID, name: PWSTR, index: PUINT32) -> BOOLEAN;
    fn file_system_resolve_reparse_points = "FspFileSystemResolveReparsePoints"(fs: *mut FSP_FILE_SYSTEM, callback: Reparse, context: PVOID, name: PWSTR, index: UINT32, last: BOOLEAN, status: PIO_STATUS_BLOCK, buffer: PVOID, size: PSIZE_T) -> NTSTATUS;
    fn file_system_stop_service_if_necessary = "FspFileSystemStopServiceIfNecessary"(fs: *mut FSP_FILE_SYSTEM, normally: BOOLEAN);
    fn nt_status_from_win32 = "FspNtStatusFromWin32"(error: DWORD) -> NTSTATUS;
}
