use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::slice;

use ::windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
use ::windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use ::windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use ::windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use ::windows::core::{HSTRING, PWSTR};

/// Uniform, immutable self-relative descriptor for the private volume.
/// DWORD-aligned as required by Windows; no pointer in it depends on storage location.
pub(crate) struct PrivateSecurity {
    descriptor: Box<[u32]>,
    len: u32,
}

impl PrivateSecurity {
    pub(crate) fn for_process() -> ::windows::core::Result<Self> {
        let mut token = HANDLE::default();
        // SAFETY: the result is an owning, real token handle, not a pseudo-handle.
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token)? };
        let token = unsafe { OwnedHandle::from_raw_handle(token.0) };
        let sid = token_user(&token, |user| {
            let mut string_sid = PWSTR::null();
            // SAFETY: the SID points inside the live TokenUser result.
            unsafe { ConvertSidToStringSidW(user.User.Sid, &raw mut string_sid)? };
            let _free = Local(string_sid.0.cast());
            // SAFETY: the conversion returned a NUL-terminated string in LocalAlloc storage.
            unsafe { string_sid.to_string() }.map_err(::windows::core::Error::from)
        })??;
        // A protected DACL (not a NULL DACL). No ambient Administrators, Everyone,
        // or service/process identity grant, and no caller-supplied security state.
        let sddl = HSTRING::from(format!("O:{sid}G:{sid}D:P(A;;FA;;;{sid})"));
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        let mut len = 0;
        // SAFETY: out-parameters are writable and the HSTRING is NUL-terminated.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &sddl,
                SDDL_REVISION_1,
                &raw mut descriptor,
                Some(&raw mut len),
            )?;
        }
        let _free = Local(descriptor.0);
        let bytes = len as usize;
        let mut storage = vec![0_u32; bytes.div_ceil(4)].into_boxed_slice();
        // SAFETY: Windows returned len bytes; storage is independent and at least len bytes.
        unsafe {
            descriptor
                .0
                .cast::<u8>()
                .copy_to_nonoverlapping(storage.as_mut_ptr().cast(), bytes);
        };
        Ok(Self {
            descriptor: storage,
            len,
        })
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        // SAFETY: descriptor stores initialized bytes in at least len bytes of storage.
        unsafe { slice::from_raw_parts(self.descriptor.as_ptr().cast(), self.len as usize) }
    }
}

fn token_user<R>(
    token: &OwnedHandle, with: impl FnOnce(&TOKEN_USER) -> R,
) -> ::windows::core::Result<R> {
    // TOKEN_USER plus one SID (at most 68 bytes), with native pointer alignment.
    let mut storage = [0_usize; 32];
    let mut len = 0;
    // SAFETY: the token is borrowed, storage is aligned and large enough for TOKEN_USER.
    unsafe {
        GetTokenInformation(
            HANDLE(token.as_raw_handle()),
            TokenUser,
            Some(storage.as_mut_ptr().cast()),
            u32::try_from(size_of_val(&storage)).expect("fixed token buffer fits in a DWORD"),
            &raw mut len,
        )?;
        Ok(with(&*storage.as_ptr().cast::<TOKEN_USER>()))
    }
}

struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: this pointer was returned by a LocalAlloc-owning Win32 conversion.
        let _ = unsafe { LocalFree(Some(HLOCAL(self.0))) };
    }
}

#[cfg(feature = "platform-dokan")]
impl PrivateSecurity {
    pub(crate) const fn byte_len(&self) -> u32 {
        self.len
    }

    /// Check the requestor only, never the mounting process as a substitute.
    pub(crate) fn check(&self, token: &OwnedHandle, desired: u32) -> crate::FsResult<u32> {
        use crate::FsError;
        use ::windows::Win32::Security::{
            AccessCheck, DuplicateToken, EqualSid, GENERIC_MAPPING, GetSecurityDescriptorOwner,
            MapGenericMask, PRIVILEGE_SET, PSID, SecurityIdentification, TOKEN_TYPE, TokenPrimary,
            TokenType,
        };
        use ::windows::core::BOOL;

        let descriptor = PSECURITY_DESCRIPTOR(self.descriptor.as_ptr().cast_mut().cast());
        let mut owner = PSID::default();
        let mut defaulted = BOOL(0);
        // SAFETY: the immutable, validated descriptor has an owner field.
        unsafe { GetSecurityDescriptorOwner(descriptor, &raw mut owner, &raw mut defaulted) }
            .map_err(|_| FsError::AccessDenied)?;
        // AccessCheck for a zero mask may succeed without any DACL grant. Enforce
        // the private owner profile even for such metadata-only opens.
        if !token_user(token, |user| unsafe {
            EqualSid(owner, user.User.Sid).is_ok()
        })
        .map_err(|_| FsError::AccessDenied)?
        {
            return Err(FsError::AccessDenied);
        }
        let mut ty = TOKEN_TYPE::default();
        let mut length = 0;
        let handle = HANDLE(token.as_raw_handle());
        unsafe {
            GetTokenInformation(
                handle,
                TokenType,
                Some((&raw mut ty).cast()),
                u32::try_from(size_of::<TOKEN_TYPE>()).expect("fixed token buffer fits in a DWORD"),
                &raw mut length,
            )
        }
        .map_err(|_| FsError::AccessDenied)?;
        let duplicate = if ty == TokenPrimary {
            let mut impersonation = HANDLE::default();
            unsafe { DuplicateToken(handle, SecurityIdentification, &raw mut impersonation) }
                .map_err(|_| FsError::AccessDenied)?;
            Some(unsafe { OwnedHandle::from_raw_handle(impersonation.0) })
        } else {
            None
        };
        let handle = duplicate
            .as_ref()
            .map_or(handle, |t| HANDLE(t.as_raw_handle()));
        let mapping = GENERIC_MAPPING {
            GenericRead: 0x0012_0089,
            GenericWrite: 0x0012_0116,
            GenericExecute: 0x0012_00a0,
            GenericAll: 0x001f_01ff,
        };
        let mut mapped = desired;
        let mut granted = 0;
        let mut permitted = BOOL(0);
        // Size and align for Win32's variable-sized privilege output. Filling a
        // larger set than this is a denial, not a request to elevate the caller.
        let mut privileges = [0_u64; 32];
        let mut privilege_bytes =
            u32::try_from(size_of_val(&privileges)).expect("fixed token buffer fits in a DWORD");
        unsafe {
            MapGenericMask(&raw mut mapped, &raw const mapping);
            AccessCheck(
                descriptor,
                handle,
                mapped,
                &raw const mapping,
                Some(privileges.as_mut_ptr().cast::<PRIVILEGE_SET>()),
                &raw mut privilege_bytes,
                &raw mut granted,
                &raw mut permitted,
            )
        }
        .map_err(|_| FsError::AccessDenied)?;
        if !permitted.as_bool() {
            return Err(FsError::AccessDenied);
        }
        Ok(granted)
    }
}

#[cfg(test)]
mod tests {
    use ::windows::Win32::Security::{IsValidSecurityDescriptor, PSECURITY_DESCRIPTOR};

    use super::PrivateSecurity;

    #[test]
    fn process_security_descriptor_is_valid() {
        let security = PrivateSecurity::for_process().expect("build process security descriptor");
        let descriptor = PSECURITY_DESCRIPTOR(security.bytes().as_ptr().cast_mut().cast());
        // SAFETY: the live storage contains a native self-relative security descriptor.
        assert!(unsafe { IsValidSecurityDescriptor(descriptor) }.as_bool());
    }
}
