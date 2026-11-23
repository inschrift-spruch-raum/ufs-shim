//! Load only known installed paths; never use the Win32 ambient search path.

use std::ffi::CStr;
use std::path::Path;

use ::windows::Win32::Foundation::{
    ERROR_BAD_EXE_FORMAT, ERROR_FILE_NOT_FOUND, ERROR_MOD_NOT_FOUND, ERROR_PATH_NOT_FOUND, FARPROC,
    FreeLibrary, HMODULE, WIN32_ERROR,
};
use ::windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use ::windows::core::{HSTRING, PCSTR};

use crate::platform::PlatformError;

pub(crate) struct Module(usize);

pub(crate) type RawExport = unsafe extern "system" fn() -> isize;

impl Module {
    pub(crate) fn open(path: &Path, name: &str) -> Result<Self, PlatformError> {
        if !path.is_absolute() {
            return Err(PlatformError::Failed(format!(
                "{name} DLL installation path is not absolute"
            )));
        }
        // SAFETY: path is absolute and NUL terminated. Dependencies can only
        // come from the DLL's installation directory or Windows System32.
        let module = unsafe {
            LoadLibraryExW(
                &HSTRING::from(path.as_os_str()),
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(|e| match WIN32_ERROR::from_error(&e) {
            Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_MOD_NOT_FOUND) => {
                PlatformError::Unavailable(format!("{name} DLL not installed: {e}"))
            }
            Some(ERROR_BAD_EXE_FORMAT) => {
                PlatformError::Incompatible("DLL architecture or format mismatch")
            }
            _ => PlatformError::Failed(format!("load installed {name} DLL: {e}")),
        })?;
        Ok(Self(module.0 as usize))
    }

    pub(crate) fn symbol(&self, name: &CStr) -> Result<RawExport, PlatformError> {
        let address: FARPROC =
            unsafe { GetProcAddress(HMODULE(self.0 as _), PCSTR(name.as_ptr().cast())) };
        address.ok_or(PlatformError::Incompatible(
            "installed DLL lacks a required native export",
        ))
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        // SAFETY: this is the reference acquired by LoadLibraryExW. A successful
        // runtime is pinned while any export may still be used.
        let _ = unsafe { FreeLibrary(HMODULE(self.0 as _)) };
    }
}

/// Check service presence separately from a version probe. An unreadable or
/// unresponsive installed driver is not a reason to skip a candidate.
pub(crate) fn require_driver(
    service: ::windows::core::PCWSTR, name: &str,
) -> Result<(), PlatformError> {
    use ::windows::Win32::Foundation::ERROR_SERVICE_DOES_NOT_EXIST;
    use ::windows::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, SC_HANDLE, SC_MANAGER_CONNECT,
        SERVICE_QUERY_STATUS,
    };
    use ::windows::core::PCWSTR;

    struct Service(SC_HANDLE);
    impl Drop for Service {
        fn drop(&mut self) {
            let _ = unsafe { CloseServiceHandle(self.0) };
        }
    }
    // SAFETY: null names select the local SCM; each successful handle is owned.
    let manager = Service(
        unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
            .map_err(|e| PlatformError::Failed(format!("open service manager for {name}: {e}")))?,
    );
    let _service = Service(
        unsafe { OpenServiceW(manager.0, service, SERVICE_QUERY_STATUS) }.map_err(|e| {
            match WIN32_ERROR::from_error(&e) {
                Some(ERROR_SERVICE_DOES_NOT_EXIST) => {
                    PlatformError::Unavailable(format!("{name} driver is not registered"))
                }
                _ => PlatformError::Failed(format!("inspect {name} driver service: {e}")),
            }
        })?,
    );
    Ok(())
}
