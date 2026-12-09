use std::ffi::c_void;
use std::sync::{Arc, mpsc};

use ::windows::Win32::Foundation::{STATUS_BUFFER_OVERFLOW, STATUS_END_OF_FILE};
use winfsp::filesystem::{
    DirMarker, FileInfo, FileSecurity, FileSystemContext, ModificationDescriptor, OpenFileInfo,
    VolumeInfo,
};
use winfsp::{FspError, Result as NativeResult, U16CStr};

use crate::platform::windows::{security::PrivateSecurity, wire};
use crate::session::{Request, Session};
use crate::{
    AccessIntent as Access, AccessMode, AttributePatch, Attributes, Authorization,
    DurabilityRequirement, Entry, Filesystem, FsError, FsResult, Growth, KindConstraint, NameAt,
    NamespaceEdit, NamespaceResult, NodeId, NodeKind, OpenIntent, OpenMode, OpenOutcome,
    ReplacePolicy, RequestClass, SharePolicy, SizeUpdate, SyncLevel, SyncReceipt, SyncTarget,
    Target, TimesPatch, VolumeGeometry, WindowsAttrs, WindowsAttrsPatch, WriteAt, WriteIntent,
};

use super::directory::View;
use super::owner::{Command, Startup};
use super::table::{Open, OpenId, Table, lock};

pub(super) struct Context<F: Filesystem> {
    pub(super) session: Arc<Session<F>>,
    security: PrivateSecurity,
    startup: Arc<Startup>,
    owner: mpsc::Sender<Command>,
    opens: Table<F>,
}

impl<F: Filesystem> Context<F> {
    pub(super) fn new(
        session: Arc<Session<F>>, security: PrivateSecurity, startup: Arc<Startup>,
        owner: mpsc::Sender<Command>,
    ) -> Self {
        Self {
            session,
            security,
            startup,
            owner,
            opens: Table::new(),
        }
    }

    pub(super) fn geometry(&self) -> &VolumeGeometry {
        self.session
            .config()
            .geometry
            .as_ref()
            .expect("validated geometry")
    }

    fn request(&self, evidence: Authorization, class: RequestClass) -> FsResult<Request<'_, F>> {
        if class != RequestClass::Management {
            self.startup.await_ready()?;
        }
        // WinFsp supplies FSD-checked access, not a verified requester token.
        self.session.enter(None, evidence, class)
    }

    fn opened(&self, id: OpenId, right: Access) -> FsResult<(Request<'_, F>, Arc<Open<F>>)> {
        let open = self.opens.get(id)?;
        if !open.rights.contains(right) {
            return Err(FsError::AccessDenied);
        }
        let request = self.request(open.evidence(), RequestClass::Application)?;
        Ok((request, open))
    }

    fn descriptor(&self, destination: Option<&mut [c_void]>) -> NativeResult<u64> {
        let bytes = self.security.bytes();
        if let Some(buffer) = destination {
            if buffer.len() < bytes.len() {
                return Err(FspError::NTSTATUS(STATUS_BUFFER_OVERFLOW.0));
            }
            // SAFETY: the wrapper gives the byte capacity of a writable native
            // security descriptor buffer. The two allocations cannot overlap.
            unsafe {
                bytes
                    .as_ptr()
                    .copy_to_nonoverlapping(buffer.as_mut_ptr().cast::<u8>(), bytes.len());
            };
        }
        Ok(bytes.len() as u64)
    }

    fn open_with(
        &self, path: &U16CStr, options: u32, granted: u32, create: Option<(u32, u64)>,
        output: &mut OpenFileInfo,
    ) -> FsResult<OpenId> {
        let names = wire::path(path.as_slice(), self.geometry().max_name_bytes.get())?;
        // FspFileSystemOpCreate forwards the packed NT CreateOptions: the
        // high byte is the disposition, already handled by WinFsp's choice
        // of Open/Create/Overwrite. The low 24 bits are the actual options.
        let options = options & 0x00ff_ffff;
        let kind = wire::kind(options)?;
        let rights = wire::access(granted, kind);
        let delete_on_cleanup = options & wire::DELETE_ON_CLOSE != 0;
        if delete_on_cleanup && (!rights.contains(Access::DELETE) || names.is_empty()) {
            return Err(FsError::AccessDenied);
        }
        let (mode, create, allocation) = match create {
            Some((flags, size)) => {
                if names.is_empty() {
                    return Err(FsError::AccessDenied);
                }
                (
                    OpenMode::CreateNew,
                    Some(wire::create_attrs(kind, flags)?),
                    (size != 0).then(|| wire::size(size)).transpose()?,
                )
            }
            None => (OpenMode::Existing, None, None),
        };
        let request = self.request(
            Authorization::WindowsAccessChecked { granted: rights },
            RequestClass::Application,
        )?;
        let pending = self.opens.reserve(&self.session)?;
        let _transition = self.opens.disposition_gate();
        let intent = OpenIntent {
            mode,
            kind,
            access: rights,
            create,
            allocation,
            share: SharePolicy::CheckedByWinFsp,
            delete_on_cleanup,
        };
        let mutation = create.is_some() || delete_on_cleanup;
        let opened = request.call(mutation, |fs, ctx| {
            fs.open(ctx, wire::address(&names), &intent)
        })?;
        let result = (|| {
            if opened.outcome
                != if create.is_some() {
                    OpenOutcome::Created
                } else {
                    OpenOutcome::OpenedExisting
                }
                || opened.entry.link.is_none() != names.is_empty()
                || opened.on_cleanup.is_some() != delete_on_cleanup
                || (kind == KindConstraint::Directory
                    && opened.entry.attrs.kind != NodeKind::Directory)
                || (kind == KindConstraint::File && opened.entry.attrs.kind != NodeKind::File)
            {
                return Err(FsError::Io);
            }
            self.info(opened.entry.id, opened.entry.attrs)
        })();
        *output.as_mut() = self.committed(mutation, result)?;
        Ok(pending.publish(opened, rights))
    }

    fn committed<T>(&self, mutated: bool, value: FsResult<T>) -> FsResult<T> {
        if mutated && value.is_err() {
            self.session.mark_degraded();
        }
        value
    }

    fn inspect_open(request: &Request<'_, F>, open: &Open<F>) -> FsResult<Entry<F::Node>> {
        let entry = request.call(false, |fs, ctx| fs.inspect(ctx, Target::Open(&open.handle)))?;
        if entry.id != open.entry.id || entry.attrs.kind != open.entry.attrs.kind {
            return Err(FsError::StaleBinding);
        }
        Ok(entry)
    }

    pub(super) fn info(&self, id: NodeId, attrs: Attributes) -> FsResult<FileInfo> {
        let rw = self.session.config().options().mode == AccessMode::ReadWrite;
        Ok(FileInfo {
            file_attributes: wire::attributes(attrs),
            allocation_size: wire::allocation(
                attrs,
                rw && attrs.kind == NodeKind::File,
                self.geometry().allocation_unit_bytes.get(),
            )?,
            file_size: wire::size(attrs.eof)?,
            creation_time: wire::to_filetime(attrs.times.created.unwrap_or(attrs.times.changed))?,
            last_access_time: wire::to_filetime(attrs.times.accessed)?,
            last_write_time: wire::to_filetime(attrs.times.modified)?,
            change_time: wire::to_filetime(attrs.times.changed)?,
            index_number: id.0.get(),
            ..FileInfo::default()
        })
    }

    fn patch(
        &self, id: OpenId, required: Access, patch: AttributePatch, output: &mut FileInfo,
    ) -> FsResult<()> {
        let (request, open) = self.opened(id, required)?;
        let attrs = request.call(true, |fs, ctx| {
            fs.set_attrs(ctx, Target::Open(&open.handle), &patch)
        })?;
        let info = if attrs.kind == open.entry.attrs.kind {
            self.info(open.entry.id, attrs)
        } else {
            Err(FsError::Io)
        };
        *output = self.committed(true, info)?;
        Ok(())
    }
}

fn native<T>(result: FsResult<T>) -> NativeResult<T> {
    result.map_err(|e| FspError::NTSTATUS(wire::status(e).0))
}

impl<F: Filesystem> FileSystemContext for Context<F> {
    type FileContext = OpenId;

    fn get_security_by_name(
        &self, path: &U16CStr, buffer: Option<&mut [c_void]>,
        _resolve: impl FnOnce(&U16CStr) -> Option<FileSecurity>,
    ) -> NativeResult<FileSecurity> {
        let names = native(wire::path(
            path.as_slice(),
            self.geometry().max_name_bytes.get(),
        ))?;
        let request =
            native(self.request(Authorization::SecurityProbe, RequestClass::Application))?;
        let attrs = native(request.call(false, |fs, ctx| {
            fs.inspect(ctx, Target::Node(wire::address(&names)))
        }))?
        .attrs;
        Ok(FileSecurity {
            reparse: false,
            sz_security_descriptor: self.descriptor(buffer)?,
            attributes: wire::attributes(attrs),
        })
    }

    fn get_security(&self, id: &OpenId, buffer: Option<&mut [c_void]>) -> NativeResult<u64> {
        let (_request, _open) = native(self.opened(*id, Access::default()))?;
        self.descriptor(buffer)
    }

    fn set_security(
        &self, _id: &OpenId, _information: u32, _modification: ModificationDescriptor,
    ) -> NativeResult<()> {
        // Make refusal explicit: Win32 can treat the wrapper’s default
        // STATUS_INVALID_DEVICE_REQUEST as success on a non-ACL filesystem.
        native(Err(FsError::Unsupported))
    }

    fn open(
        &self, path: &U16CStr, options: u32, granted: u32, output: &mut OpenFileInfo,
    ) -> NativeResult<OpenId> {
        native(self.open_with(path, options, granted, None, output))
    }

    fn create(
        &self, path: &U16CStr, options: u32, granted: u32, flags: u32,
        _descriptor: Option<&[c_void]>, allocation: u64, extra: Option<&[u8]>, reparse: bool,
        output: &mut OpenFileInfo,
    ) -> NativeResult<OpenId> {
        if reparse || extra.is_some_and(|bytes| !bytes.is_empty()) {
            return native(Err(FsError::Unsupported));
        }
        native(self.open_with(path, options, granted, Some((flags, allocation)), output))
    }

    fn overwrite(
        &self, id: &OpenId, flags: u32, replace: bool, allocation: u64, extra: Option<&[u8]>,
        output: &mut FileInfo,
    ) -> NativeResult<()> {
        let result = (|| {
            if extra.is_some_and(|bytes| !bytes.is_empty()) {
                return Err(FsError::Unsupported);
            }
            let attrs = wire::windows_attrs(flags)?;
            self.patch(
                *id,
                Access::WRITE_DATA,
                AttributePatch {
                    size: Some(SizeUpdate::OverwriteReset {
                        allocation: (allocation != 0)
                            .then(|| wire::size(allocation))
                            .transpose()?,
                    }),
                    windows: Some(if replace {
                        WindowsAttrsPatch::Replace(attrs)
                    } else {
                        WindowsAttrsPatch::Merge {
                            set: attrs,
                            clear: WindowsAttrs::default(),
                        }
                    }),
                    ..AttributePatch::default()
                },
                output,
            )
        })();
        if result.is_err() {
            self.opens.failed_overwrite(*id);
        }
        native(result)
    }

    fn cleanup(&self, id: &OpenId, _path: Option<&U16CStr>, flags: u32) {
        let _request = self.request(Authorization::VolumeManagement, RequestClass::Management);
        let delete = flags & (winfsp::constants::FspCleanupFlags::FspCleanupDelete as u32) != 0;
        if self.opens.cleanup(*id, delete).is_err() && delete {
            self.session.mark_degraded();
        }
    }

    fn close(&self, id: OpenId) {
        let _request = self.request(Authorization::VolumeManagement, RequestClass::Management);
        self.opens.close(id);
    }

    fn set_delete(&self, id: &OpenId, _path: &U16CStr, delete: bool) -> NativeResult<()> {
        let (request, open) = native(self.opened(*id, Access::DELETE))?;
        native(self.opens.set_delete(*id, delete, || {
            request.call(true, |fs, ctx| fs.prepare_unlink(ctx, &open.handle))
        }))
    }

    fn get_file_info(&self, id: &OpenId, output: &mut FileInfo) -> NativeResult<()> {
        let (request, open) = native(self.opened(*id, Access::default()))?;
        let entry = native(Self::inspect_open(&request, &open))?;
        *output = native(self.info(entry.id, entry.attrs))?;
        Ok(())
    }

    fn read(&self, id: &OpenId, buffer: &mut [u8], offset: u64) -> NativeResult<u32> {
        let (request, open) = native(self.opened(*id, Access::READ_DATA))?;
        native(self.session.check_io_size(buffer.len()))?;
        native(range(offset, buffer.len()))?;
        if open.entry.attrs.kind != NodeKind::File {
            return native(Err(FsError::IsDirectory));
        }
        let read =
            native(request.call(false, |fs, ctx| fs.read(ctx, &open.handle, offset, buffer)))?;
        if read.count > buffer.len()
            || (read.count < buffer.len() && !read.at_eof)
            || (buffer.is_empty() && read.at_eof)
        {
            return native(Err(FsError::Io));
        }
        if read.at_eof && read.count == 0 {
            return Err(FspError::NTSTATUS(STATUS_END_OF_FILE.0));
        }
        native(u32::try_from(read.count).map_err(|_| FsError::Io))
    }

    fn write(
        &self, id: &OpenId, bytes: &[u8], offset: u64, append: bool, constrained: bool,
        output: &mut FileInfo,
    ) -> NativeResult<u32> {
        let open = native(self.opens.get(*id))?;
        let append = append
            || (!open.rights.contains(Access::WRITE_DATA)
                && open.rights.contains(Access::APPEND_DATA));
        let right = if append {
            Access::WRITE_DATA | Access::APPEND_DATA
        } else {
            Access::WRITE_DATA
        };
        if !open.rights.intersects(right) {
            return native(Err(FsError::AccessDenied));
        }
        let request = native(self.request(
            open.evidence(),
            if constrained {
                RequestClass::PagingIo
            } else {
                RequestClass::Application
            },
        ))?;
        native(self.session.check_io_size(bytes.len()))?;
        if open.entry.attrs.kind != NodeKind::File {
            return native(Err(FsError::IsDirectory));
        }
        let at = if append {
            WriteAt::Append
        } else {
            native(range(offset, bytes.len()))?;
            WriteAt::Offset(offset)
        };
        let growth = if constrained {
            Growth::KeepEof
        } else {
            Growth::Allow
        };
        let write = native(request.call(true, |fs, ctx| {
            fs.write(ctx, &open.handle, WriteIntent { at, growth }, bytes)
        }))?;
        let result = (|| {
            if write.count > bytes.len()
                || (!constrained && write.count != bytes.len())
                || (constrained && append && write.count != 0)
                || write.attrs.kind != NodeKind::File
            {
                return Err(FsError::Io);
            }
            *output = self.info(open.entry.id, write.attrs)?;
            u32::try_from(write.count).map_err(|_| FsError::Io)
        })();
        native(self.committed(true, result))
    }

    fn rename(&self, id: &OpenId, from: &U16CStr, to: &U16CStr, replace: bool) -> NativeResult<()> {
        let (request, open) = native(self.opened(*id, Access::RENAME_SOURCE))?;
        let name_limit = self.geometry().max_name_bytes.get();
        let from = native(wire::path(from.as_slice(), name_limit))?;
        let to = native(wire::path(to.as_slice(), name_limit))?;
        if from.is_empty() || to.is_empty() || open.entry.link.is_none() {
            return native(Err(FsError::AccessDenied));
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
        let result = native(request.call(true, |fs, ctx| fs.edit_namespace(ctx, edit)))?;
        native(self.committed(
            true,
            match result {
                NamespaceResult::Entry(entry)
                    if entry.id == open.entry.id && entry.link == open.entry.link =>
                {
                    Ok(())
                }
                _ => Err(FsError::Io),
            },
        ))
    }

    fn set_basic_info(
        &self, id: &OpenId, flags: u32, creation: u64, access: u64, write: u64, change: u64,
        output: &mut FileInfo,
    ) -> NativeResult<()> {
        let windows = if flags == u32::MAX {
            None
        } else {
            Some(WindowsAttrsPatch::Replace(native(wire::windows_attrs(
                flags,
            ))?))
        };
        let times = TimesPatch {
            created: native(wire::from_filetime(creation))?,
            accessed: native(wire::from_filetime(access))?,
            modified: native(wire::from_filetime(write))?,
            changed: native(wire::from_filetime(change))?,
        };
        native(self.patch(
            *id,
            Access::WRITE_ATTRIBUTES,
            AttributePatch {
                times,
                windows,
                ..AttributePatch::default()
            },
            output,
        ))
    }

    fn set_file_size(
        &self, id: &OpenId, size: u64, allocation: bool, output: &mut FileInfo,
    ) -> NativeResult<()> {
        let size = native(wire::size(size))?;
        let size = if allocation {
            SizeUpdate::Allocation(size)
        } else {
            SizeUpdate::EndOfFile(size)
        };
        native(self.patch(
            *id,
            Access::WRITE_DATA,
            AttributePatch {
                size: Some(size),
                ..AttributePatch::default()
            },
            output,
        ))
    }

    fn flush(&self, id: Option<&OpenId>, output: &mut FileInfo) -> NativeResult<()> {
        let (request, open) = match id {
            Some(id) => {
                let (request, open) = native(self.opened(*id, Access::default()))?;
                (request, Some(open))
            }
            None => (
                native(self.request(Authorization::VolumeManagement, RequestClass::Management))?,
                None,
            ),
        };
        let target = open
            .as_ref()
            .map_or(SyncTarget::Volume, |open| SyncTarget::Open(&open.handle));
        let receipt = native(request.call(false, |fs, ctx| {
            fs.sync(ctx, target, SyncLevel::DataAndMetadata)
        }))?;
        if receipt != SyncReceipt::Stable
            && !(receipt == SyncReceipt::Volatile
                && self.session.config().options().durability
                    == DurabilityRequirement::AllowVolatile)
        {
            return native(Err(FsError::Io));
        }
        if let Some(open) = open {
            let entry = native(Self::inspect_open(&request, &open))?;
            *output = native(self.info(entry.id, entry.attrs))?;
        }
        Ok(())
    }

    fn get_volume_info(&self, output: &mut VolumeInfo) -> NativeResult<()> {
        let request =
            native(self.request(Authorization::VolumeManagement, RequestClass::Management))?;
        let space = native(
            request
                .call(false, Filesystem::space)
                .and_then(wire::check_space),
        )?;
        output.total_size = space.total_bytes;
        output.free_size = space.available_bytes;
        output.set_volume_label(self.geometry().label.as_deref().unwrap_or(""));
        Ok(())
    }

    fn read_directory(
        &self, id: &OpenId, _pattern: Option<&U16CStr>, marker: DirMarker<'_>, buffer: &mut [u8],
    ) -> NativeResult<u32> {
        let (request, open) = native(self.opened(*id, Access::LIST_DIRECTORY))?;
        if open.entry.attrs.kind != NodeKind::Directory {
            return native(Err(FsError::NotDirectory));
        }
        let view = {
            let mut slot = lock(&open.view);
            if slot.is_none() {
                *slot = Some(Arc::new(native(View::begin(self, &request, &open))?));
            }
            slot.as_ref().expect("view installed").clone()
        };
        native(view.render(self, &request, &marker, buffer))
    }

    fn dispatcher_stopped(&self, normally: bool) {
        self.session.close_application_gate();
        self.startup.close();
        if !normally {
            let _ = self.owner.send(Command::Disconnected);
        }
    }
}

fn range(offset: u64, bytes: usize) -> FsResult<()> {
    let end = offset
        .checked_add(u64::try_from(bytes).map_err(|_| FsError::InvalidArgument)?)
        .ok_or(FsError::InvalidArgument)?;
    wire::size(end)?;
    Ok(())
}
