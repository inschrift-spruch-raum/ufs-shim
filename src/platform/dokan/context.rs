use std::ffi::c_void;
use std::num::NonZeroUsize;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use ::windows::Win32::Foundation::{NTSTATUS, STATUS_CANNOT_MAKE};
use dokan_sys::PDOKAN_FILE_INFO;
use widestring::U16CStr;
use winapi::shared::minwindef::FILETIME;
use winapi::um::handleapi::INVALID_HANDLE_VALUE;

use crate::platform::windows::{security::PrivateSecurity, wire};
use crate::session::{Request, Session};
use crate::{
    AccessIntent as Access, AttributePatch, Attributes, Authorization, DirCursor, DirItem,
    DurabilityRequirement, Entry, Filesystem, FsError, FsResult, Growth, KindConstraint, NameAt,
    NamespaceEdit, NamespaceResult, NodeKind, OpenIntent, OpenMode, OpenOutcome, ReplacePolicy,
    RequestClass, RequestIdentity, ScanBudget, SharePolicy, ShareRights, SizeUpdate, SpaceInfo,
    SyncLevel, SyncReceipt, SyncTarget, Target, TimeUpdate, TimesPatch, VolumeGeometry,
    WindowsAttrsPatch, WriteAt, WriteIntent,
};

use super::link;
use super::table::{Open, OpenId, Table, lock};

#[derive(Clone, Copy)]
pub(super) struct CreateRequest {
    pub(super) desired: u32,
    pub(super) flags: u32,
    pub(super) share: u32,
    pub(super) disposition: u32,
    pub(super) options: u32,
}

impl CreateRequest {
    fn intent(self, granted: u32, root: bool) -> FsResult<OpenIntent> {
        let Self {
            flags,
            share,
            disposition,
            options,
            ..
        } = self;
        let kind = wire::kind(options)?;
        let rights = wire::access(
            granted,
            if root && kind == KindConstraint::Any {
                KindConstraint::Directory
            } else {
                kind
            },
        );
        let delete_on_cleanup = options & wire::DELETE_ON_CLOSE != 0;
        if delete_on_cleanup && (!rights.contains(Access::DELETE) || root) {
            return Err(FsError::AccessDenied);
        }
        let mode = match disposition {
            1 => OpenMode::Existing,
            2 => OpenMode::CreateNew,
            3 => OpenMode::OpenOrCreate,
            4 => OpenMode::TruncateExisting,
            5 => OpenMode::TruncateOrCreate,
            0 => return Err(FsError::Unsupported), // FILE_SUPERSEDE is not overwrite.
            _ => return Err(FsError::InvalidArgument),
        };
        if share & !7 != 0 {
            return Err(FsError::InvalidArgument);
        }
        let truncates = matches!(
            mode,
            OpenMode::TruncateExisting | OpenMode::TruncateOrCreate
        );
        if truncates && !rights.contains(Access::WRITE_DATA) {
            return Err(FsError::AccessDenied);
        }
        let create = matches!(
            mode,
            OpenMode::CreateNew | OpenMode::OpenOrCreate | OpenMode::TruncateOrCreate
        )
        .then(|| wire::create_attrs(kind, flags))
        .transpose()?;
        if truncates {
            wire::windows_attrs(flags)?;
        }
        Ok(OpenIntent {
            mode,
            kind,
            access: rights,
            create,
            allocation: None,
            delete_on_cleanup,
            share: SharePolicy::CheckExplicit(ShareRights {
                read: share & 1 != 0,
                write: share & 2 != 0,
                delete: share & 4 != 0,
            }),
        })
    }
}

pub(super) struct Context<'a, F: Filesystem> {
    pub(super) session: &'a Session<F>,
    pub(super) security: PrivateSecurity,
    pub(super) opens: Table<F>,
    pub(super) native_mounted: AtomicBool,
    pub(super) native_dispatch: AtomicBool,
}

impl<'a, F: Filesystem> Context<'a, F> {
    pub(super) fn new(session: &'a Session<F>, security: PrivateSecurity) -> Self {
        Self {
            session,
            security,
            opens: Table::new(),
            native_mounted: AtomicBool::new(false),
            native_dispatch: AtomicBool::new(false),
        }
    }

    pub(super) fn geometry(&self) -> &VolumeGeometry {
        self.session
            .config()
            .geometry
            .as_ref()
            .expect("validated geometry")
    }

    // Dokan exposes a requestor token only at ZwCreateFile. All other object
    // callbacks use an exact context, not PID or a path-only implicit reopen.
    pub(super) fn create(
        &self, path: &U16CStr, create: CreateRequest, info: PDOKAN_FILE_INFO,
    ) -> Result<(OpenId, OpenOutcome, NodeKind), NTSTATUS> {
        // SAFETY: info is live and this function is called only by ZwCreateFile.
        let token = unsafe { link::requester_token(info) };
        if token.is_null() || token == INVALID_HANDLE_VALUE {
            return Err(wire::status(FsError::AccessDenied));
        }
        let token = unsafe { OwnedHandle::from_raw_handle(token.cast::<c_void>()) };
        let result = self.security.check(&token, create.desired);
        drop(token);
        let granted = result.map_err(wire::status)?;
        self.open_with(path, granted, create).map_err(|error| {
            // Dokan interprets COLLISION with these two dispositions as a
            // successful open. Never send that signal without a real Context.
            if error == FsError::Exists && matches!(create.disposition, 3 | 5) {
                STATUS_CANNOT_MAKE
            } else {
                wire::status(error)
            }
        })
    }

    fn open_with(
        &self, path: &U16CStr, granted: u32, create: CreateRequest,
    ) -> FsResult<(OpenId, OpenOutcome, NodeKind)> {
        let names = wire::path(path.as_slice(), self.geometry().max_name_bytes.get())?;
        let intent = create.intent(granted, names.is_empty())?;
        let OpenIntent {
            kind,
            mode,
            access: rights,
            delete_on_cleanup,
            ..
        } = intent;
        let request = self.session.enter(
            Some(RequestIdentity::WindowsVolumeOwner),
            Authorization::WindowsAccessChecked { granted: rights },
            RequestClass::Application,
        )?;
        let pending = self.opens.reserve(self.session)?;
        let _transition = self.opens.disposition_gate();
        let mutates = mode != OpenMode::Existing || delete_on_cleanup;
        let opened = request.call(mutates, |fs, cx| {
            fs.open(cx, wire::address(&names), &intent)
        })?;
        let outcome = opened.outcome;
        let actual_kind = opened.entry.attrs.kind;
        let valid_outcome = matches!(
            (mode, outcome),
            (
                OpenMode::Existing | OpenMode::OpenOrCreate,
                OpenOutcome::OpenedExisting
            ) | (
                OpenMode::CreateNew | OpenMode::OpenOrCreate | OpenMode::TruncateOrCreate,
                OpenOutcome::Created
            ) | (
                OpenMode::TruncateExisting | OpenMode::TruncateOrCreate,
                OpenOutcome::TruncatedExisting
            )
        );
        let result = if !valid_outcome
            || opened.entry.link.is_none() != names.is_empty()
            || opened.on_cleanup.is_some() != delete_on_cleanup
            || matches!(
                (kind, actual_kind),
                (KindConstraint::Directory, NodeKind::File)
                    | (KindConstraint::File, NodeKind::Directory)
            ) {
            Err(FsError::Io)
        } else {
            self.validate_attrs(opened.entry.attrs)
        };
        self.committed(mutates, result)?;
        let rights = wire::access(
            granted,
            if actual_kind == NodeKind::File {
                KindConstraint::File
            } else {
                KindConstraint::Directory
            },
        );
        Ok((pending.publish(opened, rights), outcome, actual_kind))
    }

    pub(super) fn request(
        &self, id: OpenId, required: Access, class: RequestClass,
    ) -> FsResult<(Request<'_, F>, Arc<Open<F>>)> {
        let open = self.opens.get(id)?;
        if class == RequestClass::Application && open.foreground_ended() {
            return Err(FsError::BadHandle);
        }
        if !open.rights.contains(required) {
            return Err(FsError::AccessDenied);
        }
        let request = self.session.enter(
            Some(RequestIdentity::WindowsVolumeOwner),
            open.evidence(),
            class,
        )?;
        Ok((request, open))
    }

    pub(super) fn cleanup(&self, id: OpenId, delete: bool) {
        let _request = self.session.enter(
            None,
            Authorization::VolumeManagement,
            RequestClass::Management,
        );
        if self.opens.cleanup(id, delete).is_err() && delete {
            self.session.mark_degraded();
        }
    }

    pub(super) fn close(&self, id: OpenId) {
        let _request = self.session.enter(
            None,
            Authorization::VolumeManagement,
            RequestClass::Management,
        );
        self.opens.close(id);
    }

    pub(super) fn read(
        &self, id: OpenId, offset: i64, buffer: &mut [u8], paging: bool,
    ) -> FsResult<u32> {
        let (request, open) = self.request(id, Access::READ_DATA, io_class(paging))?;
        self.session.check_io_size(buffer.len())?;
        let offset = range(offset, buffer.len())?;
        if open.entry.attrs.kind != NodeKind::File {
            return Err(FsError::IsDirectory);
        }
        if buffer.is_empty() {
            return Ok(0);
        }
        let read = request.call(false, |fs, cx| fs.read(cx, &open.handle, offset, buffer))?;
        if read.count > buffer.len() || (read.count < buffer.len() && !read.at_eof) {
            return Err(FsError::Io);
        }
        u32::try_from(read.count).map_err(|_| FsError::Io)
    }

    pub(super) fn write(
        &self, id: OpenId, offset: i64, data: &[u8], append: bool, paging: bool,
    ) -> FsResult<u32> {
        let (request, open) = self.request(id, Access::default(), io_class(paging))?;
        self.session.check_io_size(data.len())?;
        if open.entry.attrs.kind != NodeKind::File {
            return Err(FsError::IsDirectory);
        }
        if offset < -1 {
            return Err(FsError::InvalidArgument);
        }
        let append = append
            || offset == -1
            || (!open.rights.contains(Access::WRITE_DATA)
                && open.rights.contains(Access::APPEND_DATA));
        if if append {
            !open
                .rights
                .intersects(Access::WRITE_DATA | Access::APPEND_DATA)
        } else {
            !open.rights.contains(Access::WRITE_DATA)
        } {
            return Err(FsError::AccessDenied);
        }
        let at = if append {
            WriteAt::Append
        } else {
            WriteAt::Offset(range(offset, data.len())?)
        };
        let growth = if paging {
            Growth::KeepEof
        } else {
            Growth::Allow
        };
        let result = request.call(true, |fs, cx| {
            fs.write(cx, &open.handle, WriteIntent { at, growth }, data)
        })?;
        let count = if result.count > data.len()
            || (!paging && result.count != data.len())
            || (paging && append && result.count != 0)
            || result.attrs.kind != NodeKind::File
        {
            Err(FsError::Io)
        } else {
            self.validate_attrs(result.attrs)
                .and_then(|()| u32::try_from(result.count).map_err(|_| FsError::Io))
        };
        self.committed(true, count)
    }

    pub(super) fn inspect(&self, id: OpenId) -> FsResult<Entry<F::Node>> {
        let (request, open) = self.request(id, Access::default(), RequestClass::Application)?;
        let entry = request.call(false, |fs, cx| fs.inspect(cx, Target::Open(&open.handle)))?;
        if entry.id != open.entry.id || entry.attrs.kind != open.entry.attrs.kind {
            return Err(FsError::StaleBinding);
        }
        self.validate_attrs(entry.attrs)?;
        Ok(entry)
    }

    pub(super) fn flush(&self, id: OpenId) -> FsResult<()> {
        let (request, open) = self.request(id, Access::default(), RequestClass::Application)?;
        let receipt = request.call(false, |fs, cx| {
            fs.sync(
                cx,
                SyncTarget::Open(&open.handle),
                SyncLevel::DataAndMetadata,
            )
        })?;
        if receipt == SyncReceipt::Stable
            || (receipt == SyncReceipt::Volatile
                && self.session.config().options().durability
                    == DurabilityRequirement::AllowVolatile)
        {
            Ok(())
        } else {
            Err(FsError::Io)
        }
    }

    pub(super) fn space(&self) -> FsResult<SpaceInfo> {
        self.session
            .enter(
                None,
                Authorization::VolumeManagement,
                RequestClass::Management,
            )?
            .call(false, Filesystem::space)
            .and_then(wire::check_space)
    }

    pub(super) fn patch(&self, id: OpenId, rights: Access, patch: AttributePatch) -> FsResult<()> {
        let (request, open) = self.request(id, rights, RequestClass::Application)?;
        if patch.size.is_some() && open.entry.attrs.kind != NodeKind::File {
            return Err(FsError::IsDirectory);
        }
        let attrs = request.call(true, |fs, cx| {
            fs.set_attrs(cx, Target::Open(&open.handle), &patch)
        })?;
        self.committed(
            true,
            if attrs.kind == open.entry.attrs.kind {
                self.validate_attrs(attrs)
            } else {
                Err(FsError::Io)
            },
        )
    }

    pub(super) fn set_delete(&self, id: OpenId, kind: NodeKind, delete: bool) -> FsResult<()> {
        let (request, open) = self.request(id, Access::DELETE, RequestClass::Application)?;
        if open.entry.attrs.kind != kind {
            return Err(if kind == NodeKind::Directory {
                FsError::NotDirectory
            } else {
                FsError::IsDirectory
            });
        }
        self.opens.set_delete(id, delete, || {
            request.call(true, |fs, cx| fs.prepare_unlink(cx, &open.handle))
        })
    }

    pub(super) fn rename(
        &self, id: OpenId, from: &U16CStr, to: &U16CStr, replace: bool,
    ) -> FsResult<()> {
        let (request, open) = self.request(id, Access::RENAME_SOURCE, RequestClass::Application)?;
        let limit = self.geometry().max_name_bytes.get();
        let from = wire::path(from.as_slice(), limit)?;
        let to = wire::path(to.as_slice(), limit)?;
        if from.is_empty() || to.is_empty() || open.entry.link.is_none() {
            return Err(FsError::AccessDenied);
        }
        let edit = NamespaceEdit::Rename {
            from: NameAt::FromRoot(&from),
            to: NameAt::FromRoot(&to),
            expected_source: open.entry.link,
            replace: if replace {
                ReplacePolicy::Replace
            } else {
                ReplacePolicy::NoReplace
            },
        };
        let result = request.call(true, |fs, cx| fs.edit_namespace(cx, edit))?;
        self.committed(
            true,
            match result {
                NamespaceResult::Entry(entry)
                    if entry.id == open.entry.id && entry.link == open.entry.link =>
                {
                    Ok(())
                }
                _ => Err(FsError::Io),
            },
        )
    }

    pub(super) fn find(
        &self, id: OpenId, mut send: impl FnMut(&str, Attributes) -> FsResult<()>,
    ) -> FsResult<()> {
        let (request, open) =
            self.request(id, Access::LIST_DIRECTORY, RequestClass::Application)?;
        if open.entry.attrs.kind != NodeKind::Directory {
            return Err(FsError::NotDirectory);
        }
        let mut lists = lock(&open.lists);
        let limits = self.session.config().limits;
        let budget = ScanBudget {
            max_items: NonZeroUsize::new(limits.view_items.get().div_ceil(8)).unwrap(),
            max_bytes: NonZeroUsize::new(limits.view_bytes.get().div_ceil(8)).unwrap(),
        };
        let _view = self.session.reserve_view(budget)?;
        let scan = request.call(false, |fs, cx| fs.begin_scan(cx, &open.handle, budget))?;
        if scan.directory.id != open.entry.id
            || scan.directory.attrs.kind != NodeKind::Directory
            || scan.parent.attrs.kind != NodeKind::Directory
        {
            return Err(FsError::Io);
        }
        let bytes = size_of::<DirItem<F::Node>>()
            + size_of::<winapi::um::minwinbase::WIN32_FIND_DATAW>()
            + usize::from(self.geometry().max_name_bytes.get());
        let mut count = limits
            .native_scan_items
            .get()
            .min(limits.native_scan_bytes.get() / bytes);
        // Reserve actual entries before sending them to the native list. Retain
        // the successful scan's charges for native continuation and close.
        let mut charges = Vec::new();
        if scan.directory.id != scan.parent.id {
            if count < 2 {
                return Err(FsError::ResourceLimit);
            }
            charges.try_reserve(1).map_err(|_| FsError::ResourceLimit)?;
            charges.push(self.session.reserve_native_scan(2, 2 * bytes)?);
            count -= 2;
            send(".", scan.directory.attrs)?;
            send("..", scan.parent.attrs)?;
        }
        let mut cursor: Option<DirCursor> = None;
        let mut previous = None;
        loop {
            let limit = NonZeroUsize::new(count.min(128)).ok_or(FsError::ResourceLimit)?;
            let page = request.call(false, |fs, cx| fs.read_dir(cx, &scan.scan, cursor, limit))?;
            if page.items.len() > limit.get() || (page.items.is_empty() && !page.eof) {
                return Err(FsError::Io);
            }
            let items = page.items.len();
            if items != 0 {
                charges.try_reserve(1).map_err(|_| FsError::ResourceLimit)?;
                charges.push(self.session.reserve_native_scan(items, items * bytes)?);
                count -= items;
            }
            for item in page.items {
                if item.name.as_str().len() > usize::from(self.geometry().max_name_bytes.get())
                    || previous.as_ref().is_some_and(|prev| *prev >= item.name)
                    || cursor.is_some_and(|c| {
                        c.scan != item.after.scan || c.position >= item.after.position
                    })
                {
                    return Err(FsError::Io);
                }
                self.validate_attrs(item.entry.attrs)?;
                send(item.name.as_str(), item.entry.attrs)?;
                cursor = Some(item.after);
                previous = Some(item.name);
            }
            if page.eof {
                lists.publish(charges);
                return Ok(());
            }
        }
    }

    pub(super) fn validate_attrs(&self, attrs: Attributes) -> FsResult<()> {
        wire::size(attrs.eof)?;
        wire::allocation(
            attrs,
            self.session.config().options().mode == crate::AccessMode::ReadWrite,
            self.geometry().allocation_unit_bytes.get(),
        )?;
        wire::to_filetime(attrs.times.created.unwrap_or(attrs.times.changed))?;
        wire::to_filetime(attrs.times.accessed)?;
        wire::to_filetime(attrs.times.modified)?;
        Ok(())
    }

    fn committed<T>(&self, mutates: bool, result: FsResult<T>) -> FsResult<T> {
        if mutates && result.is_err() {
            self.session.mark_degraded();
        }
        result
    }
}

fn io_class(paging: bool) -> RequestClass {
    if paging {
        RequestClass::PagingIo
    } else {
        RequestClass::Application
    }
}
fn range(offset: i64, length: usize) -> FsResult<u64> {
    let offset = u64::try_from(offset).map_err(|_| FsError::InvalidArgument)?;
    let end = offset
        .checked_add(length as u64)
        .ok_or(FsError::InvalidArgument)?;
    wire::size(end)?;
    Ok(offset)
}

pub(super) fn attribute_patch(flags: u32) -> FsResult<AttributePatch> {
    Ok(AttributePatch {
        windows: Some(WindowsAttrsPatch::Replace(wire::windows_attrs(flags)?)),
        ..AttributePatch::default()
    })
}

pub(super) fn time_patch(
    creation: Option<&FILETIME>, access: Option<&FILETIME>, write: Option<&FILETIME>,
) -> FsResult<AttributePatch> {
    fn time(value: Option<&FILETIME>) -> FsResult<TimeUpdate> {
        let ticks = value.map_or(0, |t| {
            u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)
        });
        if ticks >= u64::MAX - 1 {
            return Err(FsError::Unsupported);
        }
        wire::from_filetime(ticks)
    }
    Ok(AttributePatch {
        times: TimesPatch {
            created: time(creation)?,
            accessed: time(access)?,
            modified: time(write)?,
            ..TimesPatch::default()
        },
        ..AttributePatch::default()
    })
}

pub(super) fn size_patch(size: i64, allocation: bool) -> FsResult<AttributePatch> {
    let size = u64::try_from(size).map_err(|_| FsError::InvalidArgument)?;
    Ok(AttributePatch {
        size: Some(if allocation {
            SizeUpdate::Allocation(size)
        } else {
            SizeUpdate::EndOfFile(size)
        }),
        ..AttributePatch::default()
    })
}
