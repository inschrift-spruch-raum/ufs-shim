use std::{ffi::OsStr, io, sync::Arc, time::Duration};

use fuser::{
    BsdFileFlags, Errno, FileAttr, FileHandle, FopenFlags, Generation, INodeNo, KernelConfig,
    LockOwner, OpenFlags, Owner, RenameFlags, ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory,
    ReplyDirectoryPlus, ReplyEmpty, ReplyEntry, ReplyOpen, ReplyStatfs, ReplyWrite, TimeOrNow,
    WriteFlags,
};

use crate::session::{Request, Session};
use crate::{
    AccessIntent, AttributePatch, Authorization, CreateAttrs, Filesystem, FsError, FsResult,
    Growth, NameAt, NamespaceEdit, NamespaceResult, NodeAddress, NodeKind, OpenMode, OpenOutcome,
    PosixAttrsPatch, ReplacePolicy, RequestClass, RequestIdentity, SizeUpdate, SyncLevel,
    SyncTarget, Target, TimeUpdate, TimesPatch, VolumeGeometry, WriteAt, WriteIntent,
};

use super::directory::View;
use super::table::{OpenRecord, Tables};
use super::wire;

const ENTRY_TTL: Duration = Duration::ZERO;
const ATTR_TTL: Duration = Duration::ZERO;
const GENERATION: Generation = Generation(1);

macro_rules! or_reply {
    ($value:expr, $reply:ident) => {
        match $value {
            Ok(value) => value,
            Err(error) => {
                $reply.error(wire::errno(error));
                return;
            }
        }
    };
}

pub(super) struct Adapter<F: Filesystem> {
    session: Arc<Session<F>>,
    tables: Tables<F>,
    mount_uid: u32,
}

impl<F: Filesystem> Adapter<F> {
    pub(super) fn new(session: Arc<Session<F>>, mount_uid: u32) -> FsResult<Self> {
        let tables = Tables::new(&session)?;
        Ok(Self {
            session,
            tables,
            mount_uid,
        })
    }

    fn geometry(&self) -> &VolumeGeometry {
        self.session
            .config()
            .geometry
            .as_ref()
            .expect("validated configuration has geometry")
    }

    fn request(
        &self, native: &fuser::Request, evidence: Authorization,
    ) -> FsResult<Request<'_, F>> {
        let identity = wire::identity(native)?;
        if !matches!(identity, RequestIdentity::Posix { uid, .. } if uid == self.mount_uid) {
            return Err(FsError::AccessDenied);
        }
        self.session
            .enter(Some(identity), evidence, RequestClass::Application)
    }

    fn posix(&self, native: &fuser::Request) -> FsResult<Request<'_, F>> {
        self.request(native, Authorization::PosixKernelChecked)
    }

    fn opened_request(
        &self, native: &fuser::Request, record: &OpenRecord<F>, required: AccessIntent,
    ) -> FsResult<Request<'_, F>> {
        if !record.rights.contains(required) {
            return Err(FsError::AccessDenied);
        }
        self.request(native, record.evidence())
    }

    fn management(&self) -> FsResult<Request<'_, F>> {
        self.session.enter(
            None,
            Authorization::VolumeManagement,
            RequestClass::Management,
        )
    }

    fn projection<T>(&self, value: FsResult<T>) -> FsResult<T> {
        // A callback may already have committed. Never retry or keep admitting
        // mutations after an impossible outcome at the reply boundary.
        if value.is_err() {
            self.session.mark_degraded();
        }
        value
    }

    fn open_inode(
        &self, native: &fuser::Request, ino: INodeNo, flags: OpenFlags, kind: NodeKind,
        reply: ReplyOpen,
    ) {
        let request = or_reply!(self.posix(native), reply);
        let intent = or_reply!(wire::open(flags.0, kind, None), reply);
        let node = or_reply!(self.tables.node(&request, ino), reply);
        let pending = or_reply!(
            self.tables.reserve_open(
                &self.session,
                if kind == NodeKind::Directory { 5 } else { 2 }
            ),
            reply
        );
        // On a read-only mount, reject writable opens before any filesystem call
        // that could reserve a writable handle. Neither open path truncates here.
        let writable = intent.access.contains(AccessIntent::WRITE_DATA);
        let opened = or_reply!(
            request.call(writable, |fs, cx| fs.open(cx, node.address(), &intent)),
            reply
        );
        if opened.outcome != OpenOutcome::OpenedExisting
            || opened.entry.id != node.entry().id
            || opened.entry.attrs.kind != kind
        {
            reply.error(Errno::EIO);
            return;
        }
        let view = if kind == NodeKind::Directory {
            Some(or_reply!(
                View::begin(&self.session, &request, &opened.handle, opened.entry.id),
                reply
            ))
        } else {
            None
        };
        let record = or_reply!(
            OpenRecord::new(
                opened,
                ino,
                intent.access,
                flags.0 & libc::O_APPEND != 0,
                view
            ),
            reply
        );
        let fh = self.tables.publish_open(pending, record);
        reply.opened(fh, FopenFlags::empty());
    }

    fn make_node(
        &self, native: &fuser::Request, parent: INodeNo, name: &OsStr, attrs: CreateAttrs,
        reply: ReplyEntry,
    ) {
        let request = or_reply!(self.posix(native), reply);
        let name = or_reply!(wire::component(self.geometry(), name), reply);
        let parent = or_reply!(self.tables.node(&request, parent), reply);
        let pin = or_reply!(Tables::<F>::reserve_lookup(&self.session), reply);
        let edit = NamespaceEdit::Create {
            at: NameAt::Child {
                parent: &parent.entry().node,
                name: &name,
            },
            attrs,
        };
        let result = or_reply!(
            request.call(true, |fs, cx| fs.edit_namespace(cx, edit)),
            reply
        );
        let NamespaceResult::Entry(entry) = result else {
            self.session.mark_degraded();
            reply.error(Errno::EIO);
            return;
        };
        let ino = self.tables.inode(entry.id);
        if ino == INodeNo::ROOT || entry.attrs.kind != attrs.kind || entry.link.is_none() {
            self.session.mark_degraded();
            reply.error(Errno::EIO);
            return;
        }
        let attr = or_reply!(
            self.projection(wire::attr(ino, entry.attrs, self.geometry())),
            reply
        );
        self.tables.publish_lookup(pin, entry);
        reply.entry(&ENTRY_TTL, &attr, GENERATION);
    }

    fn remove(
        &self, native: &fuser::Request, parent: INodeNo, name: &OsStr, expected_kind: NodeKind,
        reply: ReplyEmpty,
    ) {
        let request = or_reply!(self.posix(native), reply);
        let name = or_reply!(wire::component(self.geometry(), name), reply);
        let parent = or_reply!(self.tables.node(&request, parent), reply);
        let edit = NamespaceEdit::Remove {
            at: NameAt::Child {
                parent: &parent.entry().node,
                name: &name,
            },
            expected_kind,
        };
        match or_reply!(
            request.call(true, |fs, cx| fs.edit_namespace(cx, edit)),
            reply
        ) {
            NamespaceResult::Removed => reply.ok(),
            NamespaceResult::Entry(_) => {
                self.session.mark_degraded();
                reply.error(Errno::EIO);
            }
        }
    }

    fn access_attr(
        &self, native: &fuser::Request, ino: INodeNo, fh: Option<FileHandle>,
        reply: impl FnOnce(FsResult<FileAttr>),
    ) {
        let result = (|| {
            let open = fh.map(|fh| self.tables.opened(ino, fh, None)).transpose()?;
            let request = if let Some(slot) = &open {
                self.opened_request(native, slot.record(), AccessIntent::READ_ATTRIBUTES)?
            } else {
                self.posix(native)?
            };
            let node = if open.is_none() {
                Some(self.tables.node(&request, ino)?)
            } else {
                None
            };
            let (target, id) = if let Some(slot) = &open {
                (Target::Open(&slot.record().handle), slot.record().entry.id)
            } else {
                let node = node.as_ref().expect("one attribute target exists");
                (Target::Node(node.address()), node.entry().id)
            };
            let entry = request.call(false, |fs, cx| fs.inspect(cx, target))?;
            let result = if entry.id == id {
                wire::attr(ino, entry.attrs, self.geometry())
            } else {
                Err(FsError::StaleBinding)
            };
            Ok((result, request, open, node))
        })();
        match result {
            Ok((value, _request, _open, _node)) => reply(value),
            Err(error) => reply(Err(error)),
        }
    }

    fn release_open(&self, ino: INodeNo, fh: FileHandle, kind: NodeKind, reply: ReplyEmpty) {
        let _request = or_reply!(self.management(), reply);
        or_reply!(self.tables.release(ino, fh, kind), reply);
        reply.ok();
    }

    fn sync_open(
        &self, native: &fuser::Request, ino: INodeNo, fh: FileHandle, kind: NodeKind,
        level: SyncLevel, reply: ReplyEmpty,
    ) {
        let slot = or_reply!(self.tables.opened(ino, fh, Some(kind)), reply);
        let record = slot.record();
        let request = or_reply!(
            self.opened_request(native, record, AccessIntent::default()),
            reply
        );
        let receipt = or_reply!(
            request.call(false, |fs, cx| fs.sync(
                cx,
                SyncTarget::Open(&record.handle),
                level
            )),
            reply
        );
        or_reply!(
            wire::checked_sync(self.session.config().options().durability, level, receipt),
            reply
        );
        reply.ok();
    }
}

impl<F: Filesystem> fuser::Filesystem for Adapter<F> {
    fn init(&mut self, _: &fuser::Request, kernel: &mut KernelConfig) -> io::Result<()> {
        wire::init(self.session.config(), kernel)
    }

    fn lookup(&self, native: &fuser::Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let request = or_reply!(self.posix(native), reply);
        let name = or_reply!(wire::component(self.geometry(), name), reply);
        let parent = or_reply!(self.tables.node(&request, parent), reply);
        let pin = or_reply!(Tables::<F>::reserve_lookup(&self.session), reply);
        let target = Target::Node(NodeAddress::Named(NameAt::Child {
            parent: &parent.entry().node,
            name: &name,
        }));
        let entry = or_reply!(request.call(false, |fs, cx| fs.inspect(cx, target)), reply);
        let ino = self.tables.inode(entry.id);
        if ino == INodeNo::ROOT || entry.link.is_none() {
            reply.error(Errno::EIO);
            return;
        }
        let attr = or_reply!(wire::attr(ino, entry.attrs, self.geometry()), reply);
        self.tables.publish_lookup(pin, entry);
        reply.entry(&ENTRY_TTL, &attr, GENERATION);
    }

    fn forget(&self, _: &fuser::Request, ino: INodeNo, count: u64) {
        use std::io::Write as _;
        let Ok(_management) = self.management() else {
            return;
        };
        if let Err(error) = self.tables.forget(ino, count) {
            let _ = writeln!(
                io::stderr().lock(),
                "ufs: invalid FUSE forget for inode {} ({count}): {error}",
                ino.0
            );
        }
    }

    fn getattr(
        &self, native: &fuser::Request, ino: INodeNo, fh: Option<FileHandle>, reply: ReplyAttr,
    ) {
        self.access_attr(native, ino, fh, |attr| match attr {
            Ok(attr) => reply.attr(&ATTR_TTL, &attr),
            Err(error) => reply.error(wire::errno(error)),
        });
    }

    fn setattr(
        &self, native: &fuser::Request, ino: INodeNo, mode: Option<u32>, uid: Option<u32>,
        gid: Option<u32>, size: Option<u64>, atime: Option<TimeOrNow>, mtime: Option<TimeOrNow>,
        ctime: Option<std::time::SystemTime>, fh: Option<FileHandle>,
        birth_time: Option<std::time::SystemTime>, change_time: Option<std::time::SystemTime>,
        bkuptime: Option<std::time::SystemTime>, flags: Option<BsdFileFlags>, kill_suid_gid: bool,
        reply: ReplyAttr,
    ) {
        let request = or_reply!(self.posix(native), reply);
        if birth_time.is_some()
            || change_time.is_some()
            || bkuptime.is_some()
            || flags.is_some()
            || kill_suid_gid
        {
            reply.error(Errno::EOPNOTSUPP);
            return;
        }
        if size.is_some_and(|size| i64::try_from(size).is_err())
            || uid == Some(u32::MAX)
            || gid == Some(u32::MAX)
        {
            reply.error(Errno::EINVAL);
            return;
        }
        let open = or_reply!(
            fh.map(|fh| self.tables.opened(ino, fh, None)).transpose(),
            reply
        );
        let node = if open.is_none() {
            Some(or_reply!(self.tables.node(&request, ino), reply))
        } else {
            None
        };
        let kind = match &open {
            Some(slot) => slot.record().entry.attrs.kind,
            None => {
                node.as_ref()
                    .expect("one attribute target exists")
                    .entry()
                    .attrs
                    .kind
            }
        };
        let mode = or_reply!(
            mode.map(|mode| wire::permission_bits(mode, kind))
                .transpose(),
            reply
        );
        let posix = (mode.is_some() || uid.is_some() || gid.is_some()).then_some(PosixAttrsPatch {
            mode,
            uid,
            gid,
        });
        let patch = AttributePatch {
            size: size.map(SizeUpdate::EndOfFile),
            posix,
            windows: None,
            times: TimesPatch {
                accessed: wire::time(atime),
                modified: wire::time(mtime),
                changed: ctime.map_or(TimeUpdate::Keep, TimeUpdate::Set),
                created: TimeUpdate::Keep,
            },
        };
        let target = if let Some(slot) = &open {
            if size.is_some() && !slot.record().rights.contains(AccessIntent::WRITE_DATA) {
                reply.error(Errno::EBADF);
                return;
            }
            Target::Open(&slot.record().handle)
        } else {
            Target::Node(
                node.as_ref()
                    .expect("one attribute target exists")
                    .address(),
            )
        };
        let attrs = or_reply!(
            request.call(true, |fs, cx| fs.set_attrs(cx, target, &patch)),
            reply
        );
        if attrs.kind != kind {
            self.session.mark_degraded();
            reply.error(Errno::EIO);
            return;
        }
        let attr = or_reply!(
            self.projection(wire::attr(ino, attrs, self.geometry())),
            reply
        );
        reply.attr(&ATTR_TTL, &attr);
    }

    fn mknod(
        &self, native: &fuser::Request, parent: INodeNo, name: &OsStr, mode: u32, _: u32,
        rdev: u32, owner: Owner, reply: ReplyEntry,
    ) {
        if rdev != 0 {
            reply.error(Errno::EOPNOTSUPP);
            return;
        }
        let attrs = or_reply!(wire::create(NodeKind::File, mode, owner), reply);
        self.make_node(native, parent, name, attrs, reply);
    }

    fn mkdir(
        &self, native: &fuser::Request, parent: INodeNo, name: &OsStr, mode: u32, _: u32,
        owner: Owner, reply: ReplyEntry,
    ) {
        let attrs = or_reply!(wire::create(NodeKind::Directory, mode, owner), reply);
        self.make_node(native, parent, name, attrs, reply);
    }

    fn unlink(&self, native: &fuser::Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        self.remove(native, parent, name, NodeKind::File, reply);
    }

    fn rmdir(&self, native: &fuser::Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        self.remove(native, parent, name, NodeKind::Directory, reply);
    }

    fn rename(
        &self, native: &fuser::Request, from: INodeNo, name: &OsStr, to: INodeNo,
        destination: &OsStr, flags: RenameFlags, owner: Option<Owner>, reply: ReplyEmpty,
    ) {
        let replace = if owner.is_some() {
            reply.error(Errno::EOPNOTSUPP);
            return;
        } else if flags.is_empty() {
            ReplacePolicy::Replace
        } else if flags == RenameFlags::RENAME_NOREPLACE {
            ReplacePolicy::NoReplace
        } else {
            reply.error(Errno::EOPNOTSUPP);
            return;
        };
        let request = or_reply!(self.posix(native), reply);
        let old_name = or_reply!(wire::component(self.geometry(), name), reply);
        let target_name = or_reply!(wire::component(self.geometry(), destination), reply);
        let source = or_reply!(self.tables.node(&request, from), reply);
        let target = or_reply!(self.tables.node(&request, to), reply);
        let edit = NamespaceEdit::Rename {
            from: NameAt::Child {
                parent: &source.entry().node,
                name: &old_name,
            },
            expected_source: None,
            to: NameAt::Child {
                parent: &target.entry().node,
                name: &target_name,
            },
            replace,
        };
        or_reply!(
            request.call(true, |fs, cx| fs.edit_namespace(cx, edit)),
            reply
        );
        reply.ok();
    }

    fn open(
        &self, native: &fuser::Request, ino: INodeNo, flags: OpenFlags, kill_suid_gid: bool,
        reply: ReplyOpen,
    ) {
        if kill_suid_gid {
            reply.error(Errno::EOPNOTSUPP);
            return;
        }
        self.open_inode(native, ino, flags, NodeKind::File, reply);
    }

    fn create(
        &self, native: &fuser::Request, parent: INodeNo, file: &OsStr, mode: u32, _: u32,
        flags: i32, kill_suid_gid: bool, owner: Owner, reply: ReplyCreate,
    ) {
        if kill_suid_gid {
            reply.error(Errno::EOPNOTSUPP);
            return;
        }
        let request = or_reply!(self.posix(native), reply);
        let name = or_reply!(wire::component(self.geometry(), file), reply);
        let create = or_reply!(wire::create(NodeKind::File, mode, owner), reply);
        let intent = or_reply!(wire::open(flags, NodeKind::File, Some(create)), reply);
        let parent = or_reply!(self.tables.node(&request, parent), reply);
        let pin = or_reply!(Tables::<F>::reserve_lookup(&self.session), reply);
        let pending = or_reply!(self.tables.reserve_open(&self.session, 2), reply);
        let address = NodeAddress::Named(NameAt::Child {
            parent: &parent.entry().node,
            name: &name,
        });
        let opened = or_reply!(
            request.call(true, |fs, cx| fs.open(cx, address, &intent)),
            reply
        );
        let ino = self.tables.inode(opened.entry.id);
        if ino == INodeNo::ROOT
            || opened.entry.attrs.kind != NodeKind::File
            || opened.entry.link.is_none()
            || !matches!(
                (intent.mode, opened.outcome),
                (
                    OpenMode::CreateNew | OpenMode::OpenOrCreate,
                    OpenOutcome::Created
                ) | (OpenMode::OpenOrCreate, OpenOutcome::OpenedExisting)
            )
        {
            self.session.mark_degraded();
            reply.error(Errno::EIO);
            return;
        }
        let attr = or_reply!(
            self.projection(wire::attr(ino, opened.entry.attrs, self.geometry())),
            reply
        );
        let record = or_reply!(
            self.projection(OpenRecord::new(
                opened,
                ino,
                intent.access,
                flags & libc::O_APPEND != 0,
                None
            )),
            reply
        );
        self.tables.publish_lookup(pin, record.entry.clone());
        let fh = self.tables.publish_open(pending, record);
        reply.created(&ENTRY_TTL, &attr, GENERATION, fh, FopenFlags::empty());
    }

    fn read(
        &self, native: &fuser::Request, ino: INodeNo, fh: FileHandle, offset: u64, size: u32,
        _: OpenFlags, _: Option<LockOwner>, reply: ReplyData,
    ) {
        let slot = or_reply!(self.tables.opened(ino, fh, Some(NodeKind::File)), reply);
        let record = slot.record();
        let request = or_reply!(
            self.opened_request(native, record, AccessIntent::READ_DATA),
            reply
        );
        let len = size as usize;
        or_reply!(self.session.check_io_size(len), reply);
        or_reply!(wire::range(offset, len), reply);
        let mut out = Vec::new();
        or_reply!(
            out.try_reserve_exact(len)
                .map_err(|_| FsError::ResourceLimit),
            reply
        );
        out.resize(len, 0);
        let result = or_reply!(
            request.call(false, |fs, cx| fs.read(
                cx,
                &record.handle,
                offset,
                &mut out
            )),
            reply
        );
        if result.count > len
            || (!result.at_eof && result.count != len)
            || (len == 0 && result.at_eof)
        {
            reply.error(Errno::EIO);
        } else {
            reply.data(&out[..result.count]);
        }
    }

    fn write(
        &self, native: &fuser::Request, ino: INodeNo, fh: FileHandle, offset: u64, data: &[u8],
        flags: WriteFlags, _: OpenFlags, _: Option<LockOwner>, reply: ReplyWrite,
    ) {
        if !(flags - WriteFlags::FUSE_WRITE_LOCKOWNER).is_empty() {
            reply.error(Errno::EOPNOTSUPP);
            return;
        }
        let slot = or_reply!(self.tables.opened(ino, fh, Some(NodeKind::File)), reply);
        let record = slot.record();
        let needed = if record.append {
            AccessIntent::APPEND_DATA
        } else {
            AccessIntent::WRITE_DATA
        };
        let request = or_reply!(self.opened_request(native, record, needed), reply);
        or_reply!(self.session.check_io_size(data.len()), reply);
        let at = if record.append {
            WriteAt::Append
        } else {
            or_reply!(wire::range(offset, data.len()), reply);
            WriteAt::Offset(offset)
        };
        let length = or_reply!(
            u32::try_from(data.len()).map_err(|_| FsError::InvalidArgument),
            reply
        );
        let intent = WriteIntent {
            at,
            growth: Growth::Allow,
        };
        let written = or_reply!(
            request.call(true, |fs, cx| fs.write(cx, &record.handle, intent, data)),
            reply
        );
        if written.count != data.len() || i64::try_from(written.attrs.eof).is_err() {
            self.session.mark_degraded();
            reply.error(Errno::EIO);
        } else {
            reply.written(length);
        }
    }

    fn flush(
        &self, native: &fuser::Request, ino: INodeNo, fh: FileHandle, _: LockOwner,
        reply: ReplyEmpty,
    ) {
        self.sync_open(
            native,
            ino,
            fh,
            NodeKind::File,
            SyncLevel::ReportWriteErrors,
            reply,
        );
    }

    fn release(
        &self, _: &fuser::Request, ino: INodeNo, fh: FileHandle, _: OpenFlags,
        _: Option<LockOwner>, _: bool, reply: ReplyEmpty,
    ) {
        self.release_open(ino, fh, NodeKind::File, reply);
    }

    fn fsync(
        &self, native: &fuser::Request, ino: INodeNo, fh: FileHandle, datasync: bool,
        reply: ReplyEmpty,
    ) {
        self.sync_open(native, ino, fh, NodeKind::File, sync_level(datasync), reply);
    }

    fn opendir(&self, native: &fuser::Request, ino: INodeNo, flags: OpenFlags, reply: ReplyOpen) {
        self.open_inode(native, ino, flags, NodeKind::Directory, reply);
    }

    fn readdir(
        &self, native: &fuser::Request, ino: INodeNo, fh: FileHandle, offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let slot = or_reply!(
            self.tables.opened(ino, fh, Some(NodeKind::Directory)),
            reply
        );
        let record = slot.record();
        let request = or_reply!(
            self.opened_request(native, record, AccessIntent::LIST_DIRECTORY),
            reply
        );
        let view = or_reply!(record.view.as_ref().ok_or(FsError::BadHandle), reply);
        let _buffer = or_reply!(
            self.session
                .reserve_native_scan(0, reply.remaining_capacity()),
            reply
        );
        or_reply!(
            view.render(&self.session, &self.tables, &request, offset, &mut reply),
            reply
        );
        reply.ok();
    }

    fn readdirplus(
        &self, _: &fuser::Request, _: INodeNo, _: FileHandle, _: u64, reply: ReplyDirectoryPlus,
    ) {
        reply.error(Errno::EOPNOTSUPP);
    }

    fn releasedir(
        &self, _: &fuser::Request, ino: INodeNo, fh: FileHandle, _: OpenFlags, reply: ReplyEmpty,
    ) {
        self.release_open(ino, fh, NodeKind::Directory, reply);
    }

    fn fsyncdir(
        &self, native: &fuser::Request, ino: INodeNo, fh: FileHandle, datasync: bool,
        reply: ReplyEmpty,
    ) {
        self.sync_open(
            native,
            ino,
            fh,
            NodeKind::Directory,
            sync_level(datasync),
            reply,
        );
    }

    fn statfs(&self, native: &fuser::Request, _: INodeNo, reply: ReplyStatfs) {
        let request = or_reply!(self.posix(native), reply);
        let space = or_reply!(request.call(false, Filesystem::space), reply);
        wire::space(self.geometry(), space, reply);
    }
}

const fn sync_level(datasync: bool) -> SyncLevel {
    if datasync {
        SyncLevel::Data
    } else {
        SyncLevel::DataAndMetadata
    }
}
