use std::num::{NonZeroU16, NonZeroU32, NonZeroU64, NonZeroUsize};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::SystemTime;
use ufs::{
    AccessIntent, Attributes, Config, DirCursor, DirItem, DirPage, Entry, Filesystem, FsError,
    FsResult, KindConstraint, LinkId, Name, NameAt, NodeAddress, NodeId, NodeKind, OpenIntent,
    OpenMode, OpenOutcome, Opened, PosixAttrs, ReadOutcome, RequestContext, ScanBudget, SpaceInfo,
    StartedScan, SyncLevel, SyncReceipt, SyncTarget, Target, Times, VolumeGeometry, WindowsAttrs,
};

/// Immutable fixture for the portable interface; no simulated native privileges.
pub struct Catalog {
    root: Arc<NodeKind>,
    file: Arc<NodeKind>,
    name: Name,
    next_scan: AtomicU64,
}

pub struct CatalogOpen {
    node: Arc<NodeKind>,
    access: AccessIntent,
}

const CONTENT: &[u8] = b"portable filesystem fixture";

impl Catalog {
    pub fn new(name: Name) -> Self {
        Self {
            root: Arc::new(NodeKind::Directory),
            file: Arc::new(NodeKind::File),
            name,
            next_scan: AtomicU64::new(1),
        }
    }

    fn entry(&self, node: &Arc<NodeKind>) -> FsResult<Entry<Arc<NodeKind>>> {
        let directory = Arc::ptr_eq(node, &self.root);
        if !directory && !Arc::ptr_eq(node, &self.file) {
            return Err(FsError::StaleBinding);
        }
        let now = SystemTime::UNIX_EPOCH;
        Ok(Entry {
            node: Arc::clone(node),
            id: NodeId(if directory {
                NonZeroU64::MIN
            } else {
                NonZeroU64::new(2).unwrap()
            }),
            link: if directory {
                None
            } else {
                Some(LinkId(NonZeroU64::MIN))
            },
            attrs: Attributes {
                kind: **node,
                eof: if directory { 0 } else { CONTENT.len() as u64 },
                allocation: None,
                links: if directory { 2 } else { 1 },
                times: Times {
                    accessed: now,
                    modified: now,
                    changed: now,
                    created: None,
                },
                posix: PosixAttrs {
                    mode: if directory { 0o500 } else { 0o400 },
                    uid: 0,
                    gid: 0,
                },
                windows: WindowsAttrs::default(),
            },
        })
    }

    fn resolve(&self, address: &NodeAddress<'_, Arc<NodeKind>>) -> FsResult<Entry<Arc<NodeKind>>> {
        match address {
            NodeAddress::Root => self.entry(&self.root),
            NodeAddress::Known(node) => self.entry(node),
            NodeAddress::Named(NameAt::Child { parent, name }) => {
                if self.entry(parent)?.attrs.kind != NodeKind::Directory {
                    return Err(FsError::NotDirectory);
                }
                if *name == &self.name {
                    self.entry(&self.file)
                } else {
                    Err(FsError::NotFound)
                }
            }
            NodeAddress::Named(NameAt::FromRoot([name])) if name == &self.name => {
                self.entry(&self.file)
            }
            NodeAddress::Named(NameAt::FromRoot([])) => Err(FsError::InvalidArgument),
            NodeAddress::Named(NameAt::FromRoot(parts)) if parts.len() > 1 => {
                Err(FsError::ParentMissing)
            }
            NodeAddress::Named(_) => Err(FsError::NotFound),
        }
    }
}

impl Filesystem for Catalog {
    type Node = Arc<NodeKind>;
    type Handle = CatalogOpen;
    type DirScan = NonZeroU64;

    fn init(&mut self, config: &mut Config) -> FsResult<()> {
        config.geometry = Some(VolumeGeometry {
            label: None,
            sector_bytes: NonZeroU32::new(512).unwrap(),
            allocation_unit_bytes: NonZeroU32::new(4096).unwrap(),
            max_name_bytes: NonZeroU16::new(255).unwrap(),
        });
        Ok(())
    }

    fn inspect(
        &self, _: &RequestContext, target: Target<'_, Self::Node, Self::Handle>,
    ) -> FsResult<Entry<Self::Node>> {
        match target {
            Target::Node(address) => self.resolve(&address),
            Target::Open(opened) => self.entry(&opened.node),
        }
    }

    fn open(
        &self, _: &RequestContext, address: NodeAddress<'_, Self::Node>, intent: &OpenIntent,
    ) -> FsResult<Opened<Self::Node, Self::Handle>> {
        if intent.mode != OpenMode::Existing
            || intent.delete_on_cleanup
            || intent.allocation.is_some()
            || intent.access.intersects(
                AccessIntent::WRITE_DATA
                    | AccessIntent::APPEND_DATA
                    | AccessIntent::WRITE_ATTRIBUTES
                    | AccessIntent::DELETE
                    | AccessIntent::CREATE_CHILD
                    | AccessIntent::DELETE_CHILD
                    | AccessIntent::RENAME_SOURCE
                    | AccessIntent::RENAME_TARGET,
            )
        {
            return Err(FsError::ReadOnly);
        }
        let entry = self.resolve(&address)?;
        match (intent.kind, entry.attrs.kind) {
            (KindConstraint::File, NodeKind::Directory) => return Err(FsError::IsDirectory),
            (KindConstraint::Directory, NodeKind::File) => return Err(FsError::NotDirectory),
            _ => {}
        }
        Ok(Opened {
            handle: CatalogOpen {
                node: Arc::clone(&entry.node),
                access: intent.access,
            },
            entry,
            outcome: OpenOutcome::OpenedExisting,
            admission: None,
            on_cleanup: None,
        })
    }

    fn read(
        &self, _: &RequestContext, opened: &Self::Handle, offset: u64, out: &mut [u8],
    ) -> FsResult<ReadOutcome> {
        if self.entry(&opened.node)?.attrs.kind == NodeKind::Directory {
            return Err(FsError::IsDirectory);
        }
        if !opened.access.contains(AccessIntent::READ_DATA) {
            return Err(FsError::AccessDenied);
        }
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(CONTENT.len());
        let count = out.len().min(CONTENT.len() - start);
        out[..count].copy_from_slice(&CONTENT[start..start + count]);
        Ok(ReadOutcome {
            count,
            at_eof: !out.is_empty() && start + count == CONTENT.len(),
        })
    }

    fn begin_scan(
        &self, _: &RequestContext, opened: &Self::Handle, budget: ScanBudget,
    ) -> FsResult<StartedScan<Self::Node, Self::DirScan>> {
        if self.entry(&opened.node)?.attrs.kind != NodeKind::Directory {
            return Err(FsError::NotDirectory);
        }
        if !opened.access.contains(AccessIntent::LIST_DIRECTORY) {
            return Err(FsError::AccessDenied);
        }
        if budget.max_bytes.get() < size_of::<Self::DirScan>() {
            return Err(FsError::ResourceLimit);
        }
        let id = self
            .next_scan
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1));
        let scan = NonZeroU64::new(id.map_err(|_| FsError::ResourceLimit)?).ok_or(FsError::Io)?;
        Ok(StartedScan {
            scan,
            directory: self.entry(&self.root)?,
            parent: self.entry(&self.root)?,
        })
    }

    fn read_dir(
        &self, _: &RequestContext, scan: &Self::DirScan, after: Option<DirCursor>, _: NonZeroUsize,
    ) -> FsResult<DirPage<Self::Node>> {
        let cursor = DirCursor {
            scan: *scan,
            position: NonZeroU64::MIN,
        };
        let items = match after {
            None => vec![DirItem {
                name: self.name.clone(),
                entry: self.entry(&self.file)?,
                after: cursor,
            }],
            Some(value) if value == cursor => Vec::new(),
            Some(_) => return Err(FsError::InvalidCursor),
        };
        Ok(DirPage { items, eof: true })
    }

    fn sync(
        &self, _: &RequestContext, _: SyncTarget<'_, Self::Handle>, level: SyncLevel,
    ) -> FsResult<SyncReceipt> {
        Ok(match level {
            SyncLevel::ReportWriteErrors => SyncReceipt::ErrorsChecked,
            _ => SyncReceipt::Volatile,
        })
    }

    fn space(&self, _: &RequestContext) -> FsResult<SpaceInfo> {
        Ok(SpaceInfo {
            total_bytes: 4096,
            free_bytes: 0,
            available_bytes: 0,
            nodes: None,
        })
    }
}
