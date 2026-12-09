//! A volatile, owner-only filesystem shared by the example and the native smoke test.
//!
//! The namespace maps a parent ID and name to a node. Open handles retain the
//! node across rename and unlink. The tree lock serializes namespace edits, and
//! each node lock protects its data and attributes. Native permission checks
//! gate requests, and each handle retains its own granted access.

use std::collections::BTreeMap;
use std::num::{NonZeroU16, NonZeroU32, NonZeroU64, NonZeroUsize};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use ufs::{
    AccessIntent, AttributePatch, Attributes, ClientLease, Config, CreateAttrs, CreateOwner,
    DirCursor, DirItem, DirPage, Entry, Filesystem, FsError, FsResult, Growth, KindConstraint,
    LinkId, Name, NameAt, NamespaceEdit, NamespaceResult, NodeAddress, NodeId, NodeKind,
    OpenIntent, OpenMode, OpenOutcome, Opened, PosixAttrs, PreparedUnlink, ReadOutcome,
    ReplacePolicy, RequestContext, ScanBudget, SharePolicy, ShareRights, SizeUpdate, SpaceInfo,
    StartedScan, SyncLevel, SyncReceipt, SyncTarget, Target, TimeUpdate, Times, VolumeGeometry,
    WindowsAttrs, WindowsAttrsPatch, WriteAt, WriteIntent, WriteOutcome, WriteSupport,
};

const FILE_CAPACITY: u64 = 2 * 1024 * 1024;
const ROOT: NodeId = NodeId(NonZeroU64::MAX);

type NodeRef = Arc<Node>;
type Location = (NodeId, Name);

pub struct MemFs {
    root: NodeRef,
    tree: Arc<Mutex<Tree>>,
    owner: (u32, u32),
}

pub struct Node {
    id: NodeId,
    body: Mutex<Body>,
}

struct Body {
    attrs: Attributes,
    bytes: Vec<u8>,
    admissions: BTreeMap<NonZeroU64, (ShareRights, ShareRights)>,
}

struct Tree {
    names: BTreeMap<Location, NodeRef>,
    next: u64,
    deleting: BTreeMap<NodeId, usize>,
}

pub struct Open {
    node: NodeRef,
    rights: AccessIntent,
}

pub struct Scan {
    id: NonZeroU64,
    items: Vec<DirItem<NodeRef>>,
}

impl MemFs {
    pub fn for_mount_owner() -> Self {
        #[cfg(all(target_os = "linux", feature = "platform-fuser"))]
        // SAFETY: neither effective identity query has caller preconditions.
        let owner = unsafe { (libc::geteuid(), libc::getegid()) };
        #[cfg(not(all(target_os = "linux", feature = "platform-fuser")))]
        let owner = (0, 0);
        Self {
            owner,
            root: make_node(
                ROOT,
                NodeKind::Directory,
                owner,
                0o700,
                WindowsAttrs::default(),
            ),
            tree: Arc::new(Mutex::new(Tree {
                names: BTreeMap::new(),
                next: 1,
                deleting: BTreeMap::new(),
            })),
        }
    }

    pub fn seed(&self, name: Name, bytes: &[u8]) -> FsResult<()> {
        let attrs = CreateAttrs {
            kind: NodeKind::File,
            owner: CreateOwner::WindowsVolumeOwner,
            posix_mode: Some(0o600),
            windows: WindowsAttrs::default(),
        };
        let mut tree = self.tree.lock().unwrap();
        if bytes.len() as u64 > FILE_CAPACITY {
            return Err(FsError::NoSpace);
        }
        let node = self.insert(&mut tree, (ROOT, name), attrs)?;
        let mut body = node.body.lock().unwrap();
        body.set_size(bytes.len() as u64)?;
        body.bytes.copy_from_slice(bytes);
        Ok(())
    }

    fn locate(&self, tree: &Tree, at: &NameAt<'_, NodeRef>) -> FsResult<Location> {
        let (parent, name) = match at {
            NameAt::Child { parent, name } => (Arc::clone(parent), *name),
            NameAt::FromRoot(path) => {
                let (name, ancestors) = path.split_last().ok_or(FsError::InvalidArgument)?;
                let mut parent = Arc::clone(&self.root);
                for ancestor in ancestors {
                    parent = tree
                        .names
                        .get(&(parent.id, ancestor.clone()))
                        .ok_or(FsError::ParentMissing)?
                        .clone();
                }
                (parent, name)
            }
        };
        let attrs = parent.body.lock().unwrap().attrs;
        if attrs.kind != NodeKind::Directory {
            return Err(FsError::NotDirectory);
        }
        if attrs.links == 0 {
            return Err(FsError::ParentMissing);
        }
        Ok((parent.id, name.clone()))
    }

    fn node(&self, tree: &Tree, address: &NodeAddress<'_, NodeRef>) -> FsResult<NodeRef> {
        match address {
            NodeAddress::Root => Ok(Arc::clone(&self.root)),
            NodeAddress::Known(node) => Ok(Arc::clone(node)),
            NodeAddress::Named(at) => tree
                .names
                .get(&self.locate(tree, at)?)
                .cloned()
                .ok_or(FsError::NotFound),
        }
    }

    fn insert(&self, tree: &mut Tree, at: Location, attrs: CreateAttrs) -> FsResult<NodeRef> {
        if tree.deleting.contains_key(&at.0) {
            return Err(FsError::DeletePending);
        }
        if tree.names.contains_key(&at) {
            return Err(FsError::Exists);
        }
        let owner = match attrs.owner {
            CreateOwner::Posix { uid, gid } => (uid, gid),
            CreateOwner::WindowsVolumeOwner => self.owner,
        };
        let node = make_node(
            NodeId(tree.id()?),
            attrs.kind,
            owner,
            attrs.posix_mode.unwrap_or(0o700),
            attrs.windows,
        );
        tree.names.insert(at, Arc::clone(&node));
        Ok(node)
    }

    fn target(&self, tree: &Tree, target: Target<'_, NodeRef, Open>) -> FsResult<NodeRef> {
        match target {
            Target::Node(address) => self.node(tree, &address),
            Target::Open(opened) => Ok(Arc::clone(&opened.node)),
        }
    }
}

impl Tree {
    fn id(&mut self) -> FsResult<NonZeroU64> {
        let id = self.next;
        self.next = id.checked_add(1).ok_or(FsError::ResourceLimit)?;
        NonZeroU64::new(id).ok_or(FsError::Io)
    }

    fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.names
            .iter()
            .find_map(|(name, node)| (node.id == id).then_some(name.0))
    }

    fn is_empty(&self, id: NodeId) -> bool {
        !self.names.keys().any(|(parent, _)| *parent == id)
    }
}

fn make_node(
    id: NodeId, kind: NodeKind, (uid, gid): (u32, u32), mode: u16, windows: WindowsAttrs,
) -> NodeRef {
    let now = SystemTime::now();
    Arc::new(Node {
        id,
        body: Mutex::new(Body {
            bytes: Vec::new(),
            admissions: BTreeMap::new(),
            attrs: Attributes {
                kind,
                eof: 0,
                allocation: Some(0),
                links: if kind == NodeKind::Directory { 2 } else { 1 },
                times: Times {
                    accessed: now,
                    modified: now,
                    changed: now,
                    created: Some(now),
                },
                posix: PosixAttrs { mode, uid, gid },
                windows,
            },
        }),
    })
}

fn entry(node: NodeRef) -> Entry<NodeRef> {
    let attrs = node.body.lock().unwrap().attrs;
    let id = node.id;
    Entry {
        node,
        id,
        attrs,
        link: (id != ROOT && attrs.links != 0).then_some(LinkId(id.0)),
    }
}

impl Body {
    fn set_size(&mut self, size: u64) -> FsResult<()> {
        if self.attrs.kind != NodeKind::File {
            return Err(FsError::IsDirectory);
        }
        if size > FILE_CAPACITY {
            return Err(FsError::NoSpace);
        }
        self.bytes
            .resize(usize::try_from(size).map_err(|_| FsError::NoSpace)?, 0);
        self.attrs.eof = size;
        self.attrs.allocation = Some(
            self.attrs
                .allocation
                .unwrap_or(0)
                .max(size.next_multiple_of(4096)),
        );
        Ok(())
    }

    fn allocate(&mut self, size: u64) -> FsResult<()> {
        if size > FILE_CAPACITY {
            return Err(FsError::NoSpace);
        }
        self.set_size(size.min(self.attrs.eof))?;
        self.attrs.allocation = Some(size.next_multiple_of(4096));
        Ok(())
    }
}

struct Admission {
    node: NodeRef,
    id: NonZeroU64,
}

impl Drop for Admission {
    fn drop(&mut self) {
        self.node.body.lock().unwrap().admissions.remove(&self.id);
    }
}

struct Delete {
    tree: Arc<Mutex<Tree>>,
    id: NodeId,
    at: Location,
}

impl Drop for Delete {
    fn drop(&mut self) {
        let mut tree = self.tree.lock().unwrap();
        let count = tree.deleting.get_mut(&self.id).unwrap();
        *count -= 1;
        if *count == 0 {
            tree.deleting.remove(&self.id);
        }
    }
}

impl PreparedUnlink for Delete {
    fn publish(self: Box<Self>) {
        let node = self.tree.lock().unwrap().names.remove(&self.at).unwrap();
        assert_eq!(node.id, self.id);
        node.body.lock().unwrap().attrs.links = 0;
    }
}

fn covers(share: ShareRights, needed: ShareRights) -> bool {
    (share.read || !needed.read)
        && (share.write || !needed.write)
        && (share.delete || !needed.delete)
}

fn needs(access: AccessIntent, kind: NodeKind) -> ShareRights {
    ShareRights {
        read: access.intersects(if kind == NodeKind::File {
            AccessIntent::READ_DATA
        } else {
            AccessIntent::LIST_DIRECTORY
        }),
        write: access.intersects(if kind == NodeKind::File {
            AccessIntent::WRITE_DATA | AccessIntent::APPEND_DATA
        } else {
            AccessIntent::CREATE_CHILD
        }),
        delete: access.contains(AccessIntent::DELETE),
    }
}

fn open_existing(
    tree: &Tree, node: &Node, intent: &OpenIntent, share: Option<ShareRights>, truncate: bool,
) -> FsResult<OpenOutcome> {
    if tree.deleting.contains_key(&node.id) {
        return Err(FsError::DeletePending);
    }
    if intent.mode == OpenMode::CreateNew {
        return Err(FsError::Exists);
    }
    let stat = node.body.lock().unwrap().attrs;
    check_kind(intent.kind, stat.kind)?;
    if let Some(share) = share {
        let want = needs(intent.access, stat.kind);
        let body = node.body.lock().unwrap();
        if body
            .admissions
            .values()
            .any(|(old, allowed)| !covers(*allowed, want) || !covers(share, *old))
        {
            return Err(FsError::SharingViolation);
        }
    }
    if intent.delete_on_cleanup {
        delete_approval(tree, node, stat.kind)?;
    }
    if truncate {
        let mut body = node.body.lock().unwrap();
        if body.attrs.windows.contains(WindowsAttrs::READ_ONLY) {
            return Err(FsError::AccessDenied);
        }
        body.set_size(0)?;
        body.allocate(intent.allocation.unwrap_or(0))?;
        Ok(OpenOutcome::TruncatedExisting)
    } else {
        Ok(OpenOutcome::OpenedExisting)
    }
}

fn delete_approval(tree: &Tree, node: &Node, kind: NodeKind) -> FsResult<()> {
    remove_ok(tree, node, kind)?;
    let body = node.body.lock().unwrap();
    if body.attrs.windows.contains(WindowsAttrs::READ_ONLY) {
        return Err(FsError::AccessDenied);
    }
    if body.admissions.values().any(|(_, allowed)| !allowed.delete) {
        return Err(FsError::SharingViolation);
    }
    Ok(())
}

impl MemFs {
    fn reserve_delete(&self, tree: &mut Tree, id: NodeId, at: Location) -> Box<dyn PreparedUnlink> {
        *tree.deleting.entry(id).or_insert(0) += 1;
        Box::new(Delete {
            tree: Arc::clone(&self.tree),
            id,
            at,
        })
    }
}

impl Filesystem for MemFs {
    type Node = NodeRef;
    type Handle = Open;
    type DirScan = Scan;

    fn init(&mut self, config: &mut Config) -> FsResult<()> {
        config.geometry = Some(VolumeGeometry {
            label: Some("ufs memfs".into()),
            sector_bytes: NonZeroU32::new(512).unwrap(),
            allocation_unit_bytes: NonZeroU32::new(4096).unwrap(),
            max_name_bytes: NonZeroU16::new(255).unwrap(),
        });
        config.capabilities.write_support = WriteSupport::AtomicWithPreparedUnlink;
        config.capabilities.allocation_edit = true;
        Ok(())
    }

    fn inspect(
        &self, _: &RequestContext, target: Target<'_, NodeRef, Open>,
    ) -> FsResult<Entry<NodeRef>> {
        Ok(entry(self.target(&self.tree.lock().unwrap(), target)?))
    }

    fn open(
        &self, _: &RequestContext, address: NodeAddress<'_, NodeRef>, intent: &OpenIntent,
    ) -> FsResult<Opened<NodeRef, Open>> {
        let mut tree = self.tree.lock().unwrap();
        let at = match &address {
            NodeAddress::Named(at) => Some(self.locate(&tree, at)?),
            _ => None,
        };
        if intent.delete_on_cleanup
            && (at.is_none() || !intent.access.contains(AccessIntent::DELETE))
        {
            return Err(FsError::AccessDenied);
        }
        let share = if let SharePolicy::CheckExplicit(share) = intent.share {
            Some(share)
        } else {
            None
        };
        let open_id = share.map(|_| tree.id()).transpose()?;
        let truncate = matches!(
            intent.mode,
            OpenMode::TruncateExisting | OpenMode::TruncateOrCreate
        );
        if (truncate || intent.allocation.is_some())
            && !intent.access.contains(AccessIntent::WRITE_DATA)
        {
            return Err(FsError::AccessDenied);
        }
        if intent.allocation.is_some_and(|n| n > FILE_CAPACITY) {
            return Err(FsError::NoSpace);
        }
        let (node, outcome) = match self.node(&tree, &address) {
            Ok(node) => {
                let outcome = open_existing(&tree, &node, intent, share, truncate)?;
                (node, outcome)
            }
            Err(FsError::NotFound)
                if matches!(
                    intent.mode,
                    OpenMode::CreateNew | OpenMode::OpenOrCreate | OpenMode::TruncateOrCreate
                ) =>
            {
                let attrs = intent.create.ok_or(FsError::InvalidArgument)?;
                check_kind(intent.kind, attrs.kind)?;
                if intent.delete_on_cleanup && attrs.windows.contains(WindowsAttrs::READ_ONLY) {
                    return Err(FsError::AccessDenied);
                }
                if attrs.kind == NodeKind::Directory && intent.allocation.is_some_and(|n| n != 0) {
                    return Err(FsError::IsDirectory);
                }
                let location = at.clone().ok_or(FsError::InvalidArgument)?;
                let node = self.insert(&mut tree, location, attrs)?;
                if attrs.kind == NodeKind::File
                    && let Some(size) = intent.allocation
                {
                    node.body
                        .lock()
                        .unwrap()
                        .allocate(size)
                        .expect("validated allocation");
                }
                (node, OpenOutcome::Created)
            }
            Err(error) => return Err(error),
        };
        let entry = entry(Arc::clone(&node));
        let admission = open_id.zip(share).map(|(id, share)| {
            node.body
                .lock()
                .unwrap()
                .admissions
                .insert(id, (needs(intent.access, entry.attrs.kind), share));
            ClientLease::from_guard(Admission {
                node: Arc::clone(&node),
                id,
            })
        });
        let on_cleanup = intent
            .delete_on_cleanup
            .then(|| self.reserve_delete(&mut tree, entry.id, at.unwrap()));
        Ok(Opened {
            entry,
            handle: Open {
                node,
                rights: intent.access,
            },
            outcome,
            admission,
            on_cleanup,
        })
    }

    fn prepare_unlink(
        &self, _: &RequestContext, opened: &Open,
    ) -> FsResult<Box<dyn PreparedUnlink>> {
        if !opened.rights.contains(AccessIntent::DELETE) {
            return Err(FsError::AccessDenied);
        }
        let mut tree = self.tree.lock().unwrap();
        let id = opened.node.id;
        let at = tree
            .names
            .iter()
            .find_map(|(at, node)| (node.id == id).then(|| at.clone()))
            .ok_or(FsError::StaleBinding)?;
        let kind = opened.node.body.lock().unwrap().attrs.kind;
        remove_ok(&tree, &opened.node, kind)?;
        if opened
            .node
            .body
            .lock()
            .unwrap()
            .attrs
            .windows
            .contains(WindowsAttrs::READ_ONLY)
        {
            return Err(FsError::AccessDenied);
        }
        Ok(self.reserve_delete(&mut tree, id, at))
    }

    fn read(
        &self, _: &RequestContext, opened: &Open, offset: u64, out: &mut [u8],
    ) -> FsResult<ReadOutcome> {
        if !opened.rights.contains(AccessIntent::READ_DATA) {
            return Err(FsError::AccessDenied);
        }
        let body = opened.node.body.lock().unwrap();
        let start = usize::try_from(offset.min(body.attrs.eof)).unwrap();
        let count = out.len().min(body.bytes.len() - start);
        out[..count].copy_from_slice(&body.bytes[start..start + count]);
        Ok(ReadOutcome {
            count,
            at_eof: !out.is_empty() && start + count == body.bytes.len(),
        })
    }

    fn write(
        &self, _: &RequestContext, opened: &Open, intent: WriteIntent, data: &[u8],
    ) -> FsResult<WriteOutcome> {
        let mut body = opened.node.body.lock().unwrap();
        let (offset, needed) = match intent.at {
            WriteAt::Append => (body.attrs.eof, AccessIntent::APPEND_DATA),
            WriteAt::Offset(offset) => (offset, AccessIntent::WRITE_DATA),
        };
        if body.attrs.windows.contains(WindowsAttrs::READ_ONLY)
            || !(opened.rights.contains(needed)
                || intent.at == WriteAt::Append && opened.rights.contains(AccessIntent::WRITE_DATA))
        {
            return Err(FsError::AccessDenied);
        }
        let len = match intent.growth {
            Growth::Allow => data.len() as u64,
            Growth::KeepEof => (data.len() as u64).min(body.attrs.eof.saturating_sub(offset)),
        };
        let count = usize::try_from(len).map_err(|_| FsError::NoSpace)?;
        if count != 0 {
            let end = offset.checked_add(len).ok_or(FsError::NoSpace)?;
            let start_index = usize::try_from(offset).map_err(|_| FsError::NoSpace)?;
            let end_index = usize::try_from(end).map_err(|_| FsError::NoSpace)?;
            if end > body.attrs.eof {
                body.set_size(end)?;
            }
            body.bytes[start_index..end_index].copy_from_slice(&data[..count]);
            body.attrs.times.modified = SystemTime::now();
        }
        Ok(WriteOutcome {
            count,
            attrs: body.attrs,
        })
    }

    fn set_attrs(
        &self, _: &RequestContext, target: Target<'_, NodeRef, Open>, patch: &AttributePatch,
    ) -> FsResult<Attributes> {
        let node = self.target(&self.tree.lock().unwrap(), target)?;
        let mut body = node.body.lock().unwrap();
        match patch.size {
            Some(SizeUpdate::EndOfFile(end)) => body.set_size(end)?,
            Some(SizeUpdate::Allocation(size)) => body.allocate(size)?,
            Some(SizeUpdate::OverwriteReset { allocation }) => {
                let capacity = allocation.unwrap_or(0);
                if capacity > FILE_CAPACITY {
                    return Err(FsError::NoSpace);
                }
                body.set_size(0)?;
                body.allocate(capacity)?;
            }
            None => {}
        }
        if let Some(posix) = patch.posix {
            body.attrs.posix.mode = posix.mode.unwrap_or(body.attrs.posix.mode);
            body.attrs.posix.uid = posix.uid.unwrap_or(body.attrs.posix.uid);
            body.attrs.posix.gid = posix.gid.unwrap_or(body.attrs.posix.gid);
        }
        if let Some(update) = patch.windows {
            let attrs = &mut body.attrs.windows;
            match update {
                WindowsAttrsPatch::Replace(all) => *attrs = all,
                WindowsAttrsPatch::Merge { set, clear } => {
                    *attrs = (*attrs | set).difference(clear);
                }
            }
        }
        let times = &mut body.attrs.times;
        let now = SystemTime::now();
        let update = |current, action| match action {
            TimeUpdate::Keep => current,
            TimeUpdate::Now => now,
            TimeUpdate::Set(value) => value,
        };
        times.accessed = update(times.accessed, patch.times.accessed);
        times.modified = update(times.modified, patch.times.modified);
        times.changed = update(times.changed, patch.times.changed);
        if patch.times.created != TimeUpdate::Keep {
            times.created = Some(update(now, patch.times.created));
        }
        Ok(body.attrs)
    }

    fn edit_namespace(
        &self, _: &RequestContext, edit: NamespaceEdit<'_, NodeRef>,
    ) -> FsResult<NamespaceResult<NodeRef>> {
        let mut tree = self.tree.lock().unwrap();
        match edit {
            NamespaceEdit::Create { at, attrs } => {
                let location = self.locate(&tree, &at)?;
                Ok(NamespaceResult::Entry(entry(
                    self.insert(&mut tree, location, attrs)?,
                )))
            }
            NamespaceEdit::Remove { at, expected_kind } => {
                let at = self.locate(&tree, &at)?;
                let node = tree.names.get(&at).ok_or(FsError::NotFound)?;
                if tree.deleting.contains_key(&node.id) {
                    return Err(FsError::DeletePending);
                }
                delete_approval(&tree, node, expected_kind)?;
                tree.names
                    .remove(&at)
                    .unwrap()
                    .body
                    .lock()
                    .unwrap()
                    .attrs
                    .links = 0;
                Ok(NamespaceResult::Removed)
            }
            NamespaceEdit::Rename {
                from,
                to,
                expected_source,
                replace,
            } => {
                let from = self.locate(&tree, &from)?;
                let to = self.locate(&tree, &to)?;
                let node = tree.names.get(&from).cloned().ok_or(FsError::NotFound)?;
                if expected_source.is_some_and(|link| link.0 != node.id.0) {
                    return Err(FsError::StaleBinding);
                }
                if from == to {
                    return Ok(NamespaceResult::Entry(entry(node)));
                }
                if tree.deleting.contains_key(&to.0) {
                    return Err(FsError::DeletePending);
                }
                for pending in tree.deleting.keys() {
                    let mut cursor = Some(*pending);
                    while let Some(id) = cursor {
                        if id == node.id {
                            return Err(FsError::DeletePending);
                        }
                        cursor = tree.parent(id);
                    }
                }
                let mut ancestor = Some(to.0);
                while let Some(id) = ancestor {
                    if id == node.id {
                        return Err(FsError::InvalidArgument);
                    }
                    ancestor = tree.parent(id);
                }
                if let Some(existing) = tree.names.get(&to) {
                    if replace == ReplacePolicy::NoReplace {
                        return Err(FsError::Exists);
                    }
                    if tree.deleting.contains_key(&existing.id) {
                        return Err(FsError::DeletePending);
                    }
                    delete_approval(&tree, existing, node.body.lock().unwrap().attrs.kind)?;
                    existing.body.lock().unwrap().attrs.links = 0;
                }
                tree.names.remove(&from);
                tree.names.insert(to, Arc::clone(&node));
                Ok(NamespaceResult::Entry(entry(node)))
            }
        }
    }

    fn begin_scan(
        &self, _: &RequestContext, opened: &Open, budget: ScanBudget,
    ) -> FsResult<StartedScan<NodeRef, Scan>> {
        if !opened.rights.contains(AccessIntent::LIST_DIRECTORY) {
            return Err(FsError::AccessDenied);
        }
        let mut tree = self.tree.lock().unwrap();
        let directory = entry(Arc::clone(&opened.node));
        let id = tree.id()?;
        let parent = tree
            .parent(directory.id)
            .and_then(|id| tree.names.values().find(|node| node.id == id))
            .cloned()
            .unwrap_or_else(|| Arc::clone(&self.root));
        let mut items = Vec::new();
        let mut bytes = 0;
        for ((parent, name), node) in &tree.names {
            if *parent != directory.id {
                continue;
            }
            bytes += size_of::<DirItem<NodeRef>>() + name.as_str().len();
            if items.len() == budget.max_items.get() || bytes > budget.max_bytes.get() {
                return Err(FsError::ResourceLimit);
            }
            let position = NonZeroU64::new(items.len() as u64 + 1).unwrap();
            items.push(DirItem {
                name: name.clone(),
                entry: entry(Arc::clone(node)),
                after: DirCursor { scan: id, position },
            });
        }
        Ok(StartedScan {
            scan: Scan { id, items },
            directory,
            parent: entry(parent),
        })
    }

    fn read_dir(
        &self, _: &RequestContext, scan: &Scan, after: Option<DirCursor>, limit: NonZeroUsize,
    ) -> FsResult<DirPage<NodeRef>> {
        let start = match after {
            Some(cursor) if cursor.scan == scan.id => {
                let index =
                    usize::try_from(cursor.position.get()).map_err(|_| FsError::InvalidCursor)?;
                if index > scan.items.len() {
                    return Err(FsError::InvalidCursor);
                }
                index
            }
            Some(_) => return Err(FsError::InvalidCursor),
            None => 0,
        };
        let end = start.saturating_add(limit.get()).min(scan.items.len());
        Ok(DirPage {
            items: scan.items[start..end].to_vec(),
            eof: end == scan.items.len(),
        })
    }

    fn sync(
        &self, _: &RequestContext, _: SyncTarget<'_, Open>, level: SyncLevel,
    ) -> FsResult<SyncReceipt> {
        Ok(if level == SyncLevel::ReportWriteErrors {
            SyncReceipt::ErrorsChecked
        } else {
            SyncReceipt::Volatile
        })
    }

    fn space(&self, _: &RequestContext) -> FsResult<SpaceInfo> {
        let used = self
            .tree
            .lock()
            .unwrap()
            .names
            .values()
            .map(|node| {
                node.body
                    .lock()
                    .unwrap()
                    .attrs
                    .allocation
                    .unwrap_or_default()
            })
            .sum::<u64>();
        let total_bytes = 32 * FILE_CAPACITY;
        let free_bytes = total_bytes.saturating_sub(used);
        Ok(SpaceInfo {
            total_bytes,
            free_bytes,
            available_bytes: free_bytes,
            nodes: None,
        })
    }
}

fn check_kind(constraint: KindConstraint, actual: NodeKind) -> FsResult<()> {
    match (constraint, actual) {
        (KindConstraint::File, NodeKind::Directory) => Err(FsError::IsDirectory),
        (KindConstraint::Directory, NodeKind::File) => Err(FsError::NotDirectory),
        _ => Ok(()),
    }
}

fn remove_ok(tree: &Tree, node: &Node, expected: NodeKind) -> FsResult<()> {
    let actual = node.body.lock().unwrap().attrs.kind;
    check_kind(
        match expected {
            NodeKind::File => KindConstraint::File,
            NodeKind::Directory => KindConstraint::Directory,
        },
        actual,
    )?;
    if actual == NodeKind::Directory && !tree.is_empty(node.id) {
        return Err(FsError::NotEmpty);
    }
    Ok(())
}
