//! Thin callback boundary over the fixed dokan-sys layouts. In particular,
//! zero or reused `UserContext` must not be interpreted as a Rust reference
//! (the general-purpose wrapper's `OperationInfo::context` assumes otherwise).

use std::os::windows::ffi::OsStrExt;
use std::slice;
use std::sync::atomic::Ordering;

use ::windows::Win32::Foundation::{
    NTSTATUS, STATUS_ACCESS_DENIED, STATUS_BUFFER_OVERFLOW, STATUS_INVALID_PARAMETER,
    STATUS_IO_DEVICE_ERROR, STATUS_NOT_SUPPORTED, STATUS_OBJECT_NAME_COLLISION, STATUS_SUCCESS,
};
use dokan_sys::{
    DOKAN_FILE_INFO, DOKAN_OPERATIONS, PDOKAN_FILE_INFO, PDOKAN_IO_SECURITY_CONTEXT,
    PFillFindStreamData,
};
use widestring::U16CStr;
use winapi::shared::minwindef::{BOOL, FILETIME, LPCVOID, LPVOID};
use winapi::um::fileapi::LPBY_HANDLE_FILE_INFORMATION;
use winapi::um::minwinbase::WIN32_FIND_DATAW;
use winapi::um::winnt::{PSECURITY_DESCRIPTOR, PSECURITY_INFORMATION};

use crate::platform::windows::wire;
use crate::{
    AccessIntent as Access, Attributes, Filesystem, FsError, FsResult, NodeKind, OpenOutcome,
    RequestClass,
};

use super::context::{Context, CreateRequest, attribute_patch, size_patch, time_patch};
use super::table::OpenId;

type FillFindData = unsafe extern "system" fn(*mut WIN32_FIND_DATAW, PDOKAN_FILE_INFO) -> i32;

// The pinned dokan-sys table spells the callback ABI "stdcall" even on x64.
// On the supported x86_64 MSVC target, "system" uses the same native ABI.
// Check every slot against the pinned layout, including unimplemented callbacks.
macro_rules! operation_table {
    ($fs:ident; $($field:ident: $native:ident = $callback:expr; ($($arg:ty),* $(,)?) $(-> $result:ty)?;)*) => {
        #[repr(C)]
        pub(super) struct Operations {
            $($field: Option<extern "system" fn($($arg),*) $(-> $result)?>,)*
        }

        const _: () = {
            use std::mem::{align_of, offset_of, size_of};
            assert!(size_of::<Operations>() == size_of::<DOKAN_OPERATIONS>());
            assert!(align_of::<Operations>() == align_of::<DOKAN_OPERATIONS>());
            $(assert!(offset_of!(Operations, $field) == offset_of!(DOKAN_OPERATIONS, $native));)*
        };

        pub(super) fn operations<$fs: Filesystem>() -> Operations {
            Operations { $($field: $callback,)* }
        }
    };
}

operation_table! {
    F;
    create: ZwCreateFile = Some(create::<F>);
        (*const u16, PDOKAN_IO_SECURITY_CONTEXT, u32, u32, u32, u32, u32, PDOKAN_FILE_INFO) -> i32;
    cleanup: Cleanup = Some(cleanup::<F>); (*const u16, PDOKAN_FILE_INFO);
    close: CloseFile = Some(close::<F>); (*const u16, PDOKAN_FILE_INFO);
    read: ReadFile = Some(read::<F>); (*const u16, LPVOID, u32, *mut u32, i64, PDOKAN_FILE_INFO) -> i32;
    write: WriteFile = Some(write::<F>); (*const u16, LPCVOID, u32, *mut u32, i64, PDOKAN_FILE_INFO) -> i32;
    flush: FlushFileBuffers = Some(flush::<F>); (*const u16, PDOKAN_FILE_INFO) -> i32;
    inspect: GetFileInformation = Some(inspect::<F>);
        (*const u16, LPBY_HANDLE_FILE_INFORMATION, PDOKAN_FILE_INFO) -> i32;
    find: FindFiles = Some(find::<F>); (*const u16, FillFindData, PDOKAN_FILE_INFO) -> i32;
    find_pattern: FindFilesWithPattern = None;
        (*const u16, *const u16, FillFindData, PDOKAN_FILE_INFO) -> i32;
    attributes: SetFileAttributes = Some(attributes::<F>); (*const u16, u32, PDOKAN_FILE_INFO) -> i32;
    times: SetFileTime = Some(times::<F>);
        (*const u16, *const FILETIME, *const FILETIME, *const FILETIME, PDOKAN_FILE_INFO) -> i32;
    delete_file: DeleteFile = Some(delete_file::<F>); (*const u16, PDOKAN_FILE_INFO) -> i32;
    delete_directory: DeleteDirectory = Some(delete_directory::<F>); (*const u16, PDOKAN_FILE_INFO) -> i32;
    rename: MoveFile = Some(rename::<F>); (*const u16, *const u16, BOOL, PDOKAN_FILE_INFO) -> i32;
    eof: SetEndOfFile = Some(eof::<F>); (*const u16, i64, PDOKAN_FILE_INFO) -> i32;
    allocation: SetAllocationSize = Some(allocation::<F>); (*const u16, i64, PDOKAN_FILE_INFO) -> i32;
    lock: LockFile = None; (*const u16, i64, i64, PDOKAN_FILE_INFO) -> i32;
    unlock: UnlockFile = None; (*const u16, i64, i64, PDOKAN_FILE_INFO) -> i32;
    space: GetDiskFreeSpace = Some(space::<F>); (*mut u64, *mut u64, *mut u64, PDOKAN_FILE_INFO) -> i32;
    volume: GetVolumeInformation = Some(volume::<F>);
        (*mut u16, u32, *mut u32, *mut u32, *mut u32, *mut u16, u32, PDOKAN_FILE_INFO) -> i32;
    mounted: Mounted = Some(mounted::<F>); (*const u16, PDOKAN_FILE_INFO) -> i32;
    unmounted: Unmounted = Some(unmounted::<F>); (PDOKAN_FILE_INFO) -> i32;
    security: GetFileSecurity = Some(security::<F>);
        (*const u16, PSECURITY_INFORMATION, PSECURITY_DESCRIPTOR, u32, *mut u32, PDOKAN_FILE_INFO) -> i32;
    set_security: SetFileSecurity = None;
        (*const u16, PSECURITY_INFORMATION, PSECURITY_DESCRIPTOR, u32, PDOKAN_FILE_INFO) -> i32;
    find_streams: FindStreams = None; (*const u16, PFillFindStreamData, LPVOID, PDOKAN_FILE_INFO) -> i32;
}

fn status(call: impl FnOnce() -> Result<(), NTSTATUS>) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(call))
        .unwrap_or(Err(STATUS_IO_DEVICE_ERROR))
        .err()
        .unwrap_or(STATUS_SUCCESS)
        .0
}

// All arguments originate with the version-checked DLL. The owner keeps the
// type-specific Context alive through DokanCloseHandle; pointers/slices must
// not be retained by a handler. Null optional fields are checked locally.
unsafe fn handler<'a, F: Filesystem>(
    info: PDOKAN_FILE_INFO,
) -> Result<&'a Context<'a, F>, NTSTATUS> {
    let info = unsafe { info.as_ref() }.ok_or(STATUS_INVALID_PARAMETER)?;
    let options = unsafe { info.DokanOptions.as_ref() }.ok_or(STATUS_INVALID_PARAMETER)?;
    unsafe { (options.GlobalContext as *const Context<'a, F>).as_ref() }
        .ok_or(STATUS_INVALID_PARAMETER)
}

fn opened(info: &DOKAN_FILE_INFO) -> Result<OpenId, NTSTATUS> {
    OpenId::new(info.Context).ok_or(STATUS_ACCESS_DENIED)
}

unsafe fn file_name<'a>(name: *const u16) -> Result<&'a U16CStr, NTSTATUS> {
    if name.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(unsafe { U16CStr::from_ptr_str(name) })
}

extern "system" fn create<F: Filesystem>(
    path: *const u16, _security: PDOKAN_IO_SECURITY_CONTEXT, desired: u32, attrs: u32, share: u32,
    disposition: u32, options: u32, info: PDOKAN_FILE_INFO,
) -> i32 {
    status(|| unsafe {
        let context = handler::<F>(info)?;
        context.native_dispatch.store(true, Ordering::Release);
        // Dokan can call ZwCreateFile twice with one context (target-directory
        // probes). Retire the old admission, never publish a deletion on reuse.
        if let Some(id) = OpenId::new((*info).Context) {
            (*info).Context = 0;
            context.close(id);
        }
        let (id, outcome, kind) = context.create(
            file_name(path)?,
            CreateRequest {
                desired,
                flags: attrs,
                share,
                disposition,
                options,
            },
            info,
        )?;
        (*info).Context = id.get();
        (*info).IsDirectory = u8::from(kind == NodeKind::Directory);
        if matches!(disposition, 3 | 5) && outcome != OpenOutcome::Created {
            Err(STATUS_OBJECT_NAME_COLLISION)
        } else {
            Ok(())
        }
    })
}

extern "system" fn cleanup<F: Filesystem>(_path: *const u16, info: PDOKAN_FILE_INFO) {
    status(|| unsafe {
        let context = handler::<F>(info)?;
        let delete = (*info).DeletePending != 0;
        if let Some(id) = OpenId::new((*info).Context) {
            context.cleanup(id, delete);
        } else if delete {
            context.session.mark_degraded();
        }
        Ok(())
    });
}

extern "system" fn close<F: Filesystem>(_path: *const u16, info: PDOKAN_FILE_INFO) {
    status(|| unsafe {
        let context = handler::<F>(info)?;
        if let Some(id) = OpenId::new((*info).Context) {
            (*info).Context = 0;
            context.close(id);
        }
        Ok(())
    });
}

extern "system" fn read<F: Filesystem>(
    _path: *const u16, data: LPVOID, len: u32, count: *mut u32, offset: i64, info: PDOKAN_FILE_INFO,
) -> i32 {
    status(|| unsafe {
        if count.is_null() || (len != 0 && data.is_null()) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        count.write(0);
        let context = handler::<F>(info)?;
        let id = opened(&*info)?;
        context
            .session
            .check_io_size(len as usize)
            .map_err(wire::status)?;
        let buffer = if len == 0 {
            &mut []
        } else {
            data.cast::<u8>().write_bytes(0, len as usize);
            slice::from_raw_parts_mut(data.cast::<u8>(), len as usize)
        };
        count.write(
            context
                .read(id, offset, buffer, (*info).PagingIo != 0)
                .map_err(wire::status)?,
        );
        Ok(())
    })
}

extern "system" fn write<F: Filesystem>(
    _path: *const u16, data: LPCVOID, len: u32, count: *mut u32, offset: i64,
    info: PDOKAN_FILE_INFO,
) -> i32 {
    status(|| unsafe {
        if count.is_null() || (len != 0 && data.is_null()) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        count.write(0);
        let context = handler::<F>(info)?;
        let id = opened(&*info)?;
        context
            .session
            .check_io_size(len as usize)
            .map_err(wire::status)?;
        let buffer = if len == 0 {
            &[]
        } else {
            slice::from_raw_parts(data.cast::<u8>(), len as usize)
        };
        count.write(
            context
                .write(
                    id,
                    offset,
                    buffer,
                    (*info).WriteToEndOfFile != 0,
                    (*info).PagingIo != 0,
                )
                .map_err(wire::status)?,
        );
        Ok(())
    })
}

extern "system" fn flush<F: Filesystem>(_path: *const u16, info: PDOKAN_FILE_INFO) -> i32 {
    status(|| unsafe {
        handler::<F>(info)?
            .flush(opened(&*info)?)
            .map_err(wire::status)
    })
}

extern "system" fn inspect<F: Filesystem>(
    _path: *const u16, out: LPBY_HANDLE_FILE_INFORMATION, info: PDOKAN_FILE_INFO,
) -> i32 {
    status(|| unsafe {
        if out.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let entry = handler::<F>(info)?
            .inspect(opened(&*info)?)
            .map_err(wire::status)?;
        let attrs = entry.attrs;
        let times = project_times(attrs).map_err(wire::status)?;
        let index = entry.id.0.get();
        out.write(winapi::um::fileapi::BY_HANDLE_FILE_INFORMATION {
            dwFileAttributes: wire::attributes(attrs),
            ftCreationTime: times[0],
            ftLastAccessTime: times[1],
            ftLastWriteTime: times[2],
            dwVolumeSerialNumber: 0,
            nFileSizeHigh: high(attrs.eof),
            nFileSizeLow: low(attrs.eof),
            nNumberOfLinks: attrs.links,
            nFileIndexHigh: high(index),
            nFileIndexLow: low(index),
        });
        Ok(())
    })
}

extern "system" fn find<F: Filesystem>(
    _path: *const u16, fill: FillFindData, info: PDOKAN_FILE_INFO,
) -> i32 {
    status(|| unsafe {
        handler::<F>(info)?
            .find(opened(&*info)?, |name, attrs| {
                let times = project_times(attrs)?;
                let mut entry = WIN32_FIND_DATAW {
                    dwFileAttributes: wire::attributes(attrs),
                    ftCreationTime: times[0],
                    ftLastAccessTime: times[1],
                    ftLastWriteTime: times[2],
                    nFileSizeHigh: high(attrs.eof),
                    nFileSizeLow: low(attrs.eof),
                    dwReserved0: 0,
                    dwReserved1: 0,
                    cFileName: [0; 260],
                    cAlternateFileName: [0; 14],
                };
                wide_z(
                    std::ffi::OsStr::new(name).encode_wide(),
                    &mut entry.cFileName,
                )?;
                if fill(&raw mut entry, info) == 0 {
                    Ok(())
                } else {
                    Err(FsError::ResourceLimit)
                }
            })
            .map_err(wire::status)
    })
}

fn patch<F: Filesystem>(
    info: PDOKAN_FILE_INFO, required: Access, patch: FsResult<crate::AttributePatch>,
) -> i32 {
    status(|| unsafe {
        handler::<F>(info)?
            .patch(opened(&*info)?, required, patch.map_err(wire::status)?)
            .map_err(wire::status)
    })
}

extern "system" fn attributes<F: Filesystem>(
    _path: *const u16, flags: u32, info: PDOKAN_FILE_INFO,
) -> i32 {
    patch::<F>(info, Access::WRITE_ATTRIBUTES, attribute_patch(flags))
}
extern "system" fn times<F: Filesystem>(
    _path: *const u16, c: *const FILETIME, a: *const FILETIME, m: *const FILETIME,
    info: PDOKAN_FILE_INFO,
) -> i32 {
    // SAFETY: Dokan provides optional pointers to live FILETIMEs for this call.
    patch::<F>(info, Access::WRITE_ATTRIBUTES, unsafe {
        time_patch(c.as_ref(), a.as_ref(), m.as_ref())
    })
}
extern "system" fn eof<F: Filesystem>(_path: *const u16, size: i64, info: PDOKAN_FILE_INFO) -> i32 {
    patch::<F>(info, Access::WRITE_DATA, size_patch(size, false))
}
extern "system" fn allocation<F: Filesystem>(
    _path: *const u16, size: i64, info: PDOKAN_FILE_INFO,
) -> i32 {
    patch::<F>(info, Access::WRITE_DATA, size_patch(size, true))
}

fn delete<F: Filesystem>(info: PDOKAN_FILE_INFO, kind: NodeKind) -> i32 {
    status(|| unsafe {
        handler::<F>(info)?
            .set_delete(opened(&*info)?, kind, (*info).DeletePending != 0)
            .map_err(wire::status)
    })
}
extern "system" fn delete_file<F: Filesystem>(_path: *const u16, info: PDOKAN_FILE_INFO) -> i32 {
    delete::<F>(info, NodeKind::File)
}
extern "system" fn delete_directory<F: Filesystem>(
    _path: *const u16, info: PDOKAN_FILE_INFO,
) -> i32 {
    delete::<F>(info, NodeKind::Directory)
}

extern "system" fn rename<F: Filesystem>(
    from: *const u16, to: *const u16, replace: BOOL, info: PDOKAN_FILE_INFO,
) -> i32 {
    status(|| unsafe {
        handler::<F>(info)?
            .rename(
                opened(&*info)?,
                file_name(from)?,
                file_name(to)?,
                replace != 0,
            )
            .map_err(wire::status)
    })
}

extern "system" fn space<F: Filesystem>(
    available: *mut u64, total: *mut u64, free: *mut u64, info: PDOKAN_FILE_INFO,
) -> i32 {
    status(|| unsafe {
        if available.is_null() || total.is_null() || free.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let space = handler::<F>(info)?.space().map_err(wire::status)?;
        available.write(space.available_bytes);
        total.write(space.total_bytes);
        free.write(space.free_bytes);
        Ok(())
    })
}

extern "system" fn volume<F: Filesystem>(
    label: *mut u16, label_len: u32, serial: *mut u32, component: *mut u32, flags: *mut u32,
    name: *mut u16, name_len: u32, info: PDOKAN_FILE_INFO,
) -> i32 {
    status(|| unsafe {
        let context = handler::<F>(info)?;
        context.native_dispatch.store(true, Ordering::Release);
        let geo = context.geometry();
        let _request = context
            .session
            .enter(
                None,
                crate::Authorization::VolumeManagement,
                RequestClass::Management,
            )
            .map_err(wire::status)?;
        if !label.is_null() {
            write_wide(geo.label.as_deref().unwrap_or(""), label, label_len)?;
        }
        if !name.is_null() {
            write_wide("ufs-shim", name, name_len)?;
        }
        if !serial.is_null() {
            serial.write(0);
        }
        if !component.is_null() {
            component.write(u32::from(geo.max_name_bytes.get()));
        }
        if !flags.is_null() {
            let ro = 0x0008_0000;
            let basic = 0x1 | 0x2 | 0x4; // case-sensitive, case-preserved and Unicode
            flags.write(
                basic
                    | if context.session.config().options().mode == crate::AccessMode::ReadOnly {
                        ro
                    } else {
                        0
                    },
            );
        }
        Ok(())
    })
}

extern "system" fn mounted<F: Filesystem>(_point: *const u16, info: PDOKAN_FILE_INFO) -> i32 {
    status(|| unsafe {
        handler::<F>(info)?
            .native_mounted
            .store(true, Ordering::Release);
        Ok(())
    })
}
extern "system" fn unmounted<F: Filesystem>(info: PDOKAN_FILE_INFO) -> i32 {
    status(|| unsafe {
        handler::<F>(info)?.session.close_application_gate();
        Ok(())
    })
}

extern "system" fn security<F: Filesystem>(
    _path: *const u16, flags: PSECURITY_INFORMATION, out: PSECURITY_DESCRIPTOR, len: u32,
    needed: *mut u32, info: PDOKAN_FILE_INFO,
) -> i32 {
    status(|| unsafe {
        let handler = handler::<F>(info)?;
        let (_request, _open) = handler
            .request(
                opened(&*info)?,
                Access::default(),
                RequestClass::Application,
            )
            .map_err(wire::status)?;
        if flags.is_null() || needed.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if *flags & !7 != 0 {
            return Err(STATUS_NOT_SUPPORTED);
        } // owner, group, DACL only
        let bytes = handler.security.bytes();
        needed.write(handler.security.byte_len());
        if bytes.len() > len as usize || out.is_null() {
            return Err(STATUS_BUFFER_OVERFLOW);
        }
        bytes
            .as_ptr()
            .copy_to_nonoverlapping(out.cast::<u8>(), bytes.len());
        Ok(())
    })
}

fn high(value: u64) -> u32 {
    (value >> 32) as u32
}
fn low(value: u64) -> u32 {
    let [a, b, c, d, ..] = value.to_le_bytes();
    u32::from_le_bytes([a, b, c, d])
}
fn project_times(attrs: Attributes) -> FsResult<[FILETIME; 3]> {
    let ticks = [
        attrs.times.created.unwrap_or(attrs.times.changed),
        attrs.times.accessed,
        attrs.times.modified,
    ];
    let mut result = [FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    }; 3];
    for (to, time) in result.iter_mut().zip(ticks) {
        let ticks = wire::to_filetime(time)?;
        *to = FILETIME {
            dwLowDateTime: low(ticks),
            dwHighDateTime: high(ticks),
        };
    }
    Ok(result)
}
fn wide_z(units: impl Iterator<Item = u16>, output: &mut [u16]) -> FsResult<()> {
    let mut len = 0;
    for unit in units {
        if len + 1 >= output.len() {
            return Err(FsError::ResourceLimit);
        }
        output[len] = unit;
        len += 1;
    }
    *output.get_mut(len).ok_or(FsError::ResourceLimit)? = 0;
    Ok(())
}
unsafe fn write_wide(value: &str, output: *mut u16, len: u32) -> Result<(), NTSTATUS> {
    // This ABI reports a whole UTF-16 buffer in characters. Do not form slice
    // references to the native buffer's uninitialized tail.
    if value.encode_utf16().count() >= len as usize {
        return Err(STATUS_BUFFER_OVERFLOW);
    }
    for (index, unit) in value.encode_utf16().chain([0]).enumerate() {
        unsafe { output.add(index).write(unit) };
    }
    Ok(())
}
