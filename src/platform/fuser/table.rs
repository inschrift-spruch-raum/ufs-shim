use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use fuser::{FileHandle, INodeNo};

use crate::session::{Request, Reservation, Session};
use crate::{
    AccessIntent, Authorization, ClientLease, Entry, Filesystem, FsError, FsResult, NodeAddress,
    NodeId, NodeKind, Opened, Target,
};

use super::directory::View;

pub(super) struct Tables<F: Filesystem> {
    root: OnceLock<Entry<F::Node>>,
    _root_charge: Reservation,
    indexes: Mutex<Indexes<F>>,
}

struct Indexes<F: Filesystem> {
    inodes: HashMap<INodeNo, Lookup<F::Node>>,
    opens: HashMap<FileHandle, Arc<OpenSlot<F>>>,
    next_handle: Option<u64>,
    next_cookie: Option<u64>,
}

struct Lookup<N> {
    pin: Arc<NodePin<N>>,
    count: u64,
}

pub(super) struct NodePin<N> {
    entry: OnceLock<Entry<N>>,
    _charge: Reservation,
}

pub(super) enum NodeRef<'a, F: Filesystem> {
    Root(&'a Entry<F::Node>),
    Lookup(Arc<NodePin<F::Node>>),
    Open(Arc<OpenSlot<F>>),
}

impl<F: Filesystem> NodeRef<'_, F> {
    pub(super) fn entry(&self) -> &Entry<F::Node> {
        match self {
            Self::Root(entry) => entry,
            Self::Lookup(pin) => pin.entry.get().expect("an indexed pin is initialized"),
            Self::Open(slot) => &slot.record().entry,
        }
    }

    pub(super) fn address(&self) -> NodeAddress<'_, F::Node> {
        match self {
            Self::Root(_) => NodeAddress::Root,
            Self::Lookup(_) | Self::Open(_) => NodeAddress::Known(&self.entry().node),
        }
    }
}

pub(super) struct OpenRecord<F: Filesystem> {
    pub(super) entry: Entry<F::Node>,
    pub(super) handle: F::Handle,
    _lease: Mutex<Option<ClientLease>>,
    pub(super) ino: INodeNo,
    pub(super) rights: AccessIntent,
    pub(super) append: bool,
    pub(super) view: Option<View<F>>,
}

impl<F: Filesystem> OpenRecord<F> {
    pub(super) fn new(
        opened: Opened<F::Node, F::Handle>, ino: INodeNo, rights: AccessIntent, append: bool,
        view: Option<View<F>>,
    ) -> FsResult<Self> {
        if opened.on_cleanup.is_some() {
            return Err(FsError::Io);
        }
        Ok(Self {
            entry: opened.entry,
            handle: opened.handle,
            _lease: Mutex::new(opened.admission),
            ino,
            rights,
            append,
            view,
        })
    }

    pub(super) fn evidence(&self) -> Authorization {
        Authorization::Opened {
            node: self.entry.id,
            link: self.entry.link,
            granted: self.rights,
        }
    }
}

pub(super) struct OpenSlot<F: Filesystem> {
    record: OnceLock<OpenRecord<F>>,
    _charge: Reservation,
}

impl<F: Filesystem> OpenSlot<F> {
    pub(super) fn record(&self) -> &OpenRecord<F> {
        self.record.get().expect("an indexed open is initialized")
    }
}

pub(super) struct PendingOpen<F: Filesystem> {
    id: FileHandle,
    slot: Arc<OpenSlot<F>>,
}

impl<F: Filesystem> Tables<F> {
    pub(super) fn new(session: &Session<F>) -> FsResult<Self> {
        let mut inodes = HashMap::new();
        let mut opens = HashMap::new();
        let limit = session.config().limits.live_refs.get();
        // Reserve table memory up front. With one charge per insertion (including
        // unpublished reservations), neither map can grow past this capacity.
        inodes
            .try_reserve(limit)
            .map_err(|_| FsError::ResourceLimit)?;
        opens
            .try_reserve(limit)
            .map_err(|_| FsError::ResourceLimit)?;
        Ok(Self {
            root: OnceLock::new(),
            _root_charge: session.reserve_references(1)?,
            indexes: Mutex::new(Indexes {
                inodes,
                opens,
                next_handle: Some(1),
                next_cookie: Some(1),
            }),
        })
    }

    fn init_root(&self, request: &Request<'_, F>) -> FsResult<&Entry<F::Node>> {
        if let Some(root) = self.root.get() {
            return Ok(root);
        }
        let value = request.call(false, |fs, context| {
            fs.inspect(context, Target::Node(NodeAddress::Root))
        })?;
        if value.attrs.kind != NodeKind::Directory || value.link.is_some() {
            return Err(FsError::Io);
        }
        let id = value.id;
        let _ = self.root.set(value);
        let root = self.root.get().expect("root was just initialized");
        if root.id != id {
            return Err(FsError::StaleBinding);
        }
        Ok(root)
    }

    /// A bijection on all nonzero `NodeId`s, with the root and internal number 1
    /// swapped. Readdir needs no extra inode allocation or lookup reference.
    pub(super) fn inode(&self, id: NodeId) -> INodeNo {
        let root = self
            .root
            .get()
            .expect("initialize the root before projecting an inode")
            .id;
        if id == root {
            INodeNo::ROOT
        } else if id.0.get() == INodeNo::ROOT.0 {
            INodeNo(root.0.get())
        } else {
            INodeNo(id.0.get())
        }
    }

    pub(super) fn node(&self, request: &Request<'_, F>, ino: INodeNo) -> FsResult<NodeRef<'_, F>> {
        if ino == INodeNo::ROOT {
            return Ok(NodeRef::Root(self.init_root(request)?));
        }
        let index = lock(&self.indexes);
        if let Some(found) = index.inodes.get(&ino) {
            return Ok(NodeRef::Lookup(Arc::clone(&found.pin)));
        }
        // A live fh can still pin the inode after its last lookup was forgotten.
        index
            .opens
            .values()
            .find(|slot| slot.record().ino == ino)
            .map(|slot| NodeRef::Open(Arc::clone(slot)))
            .ok_or(FsError::StaleBinding)
    }

    pub(super) fn reserve_lookup(session: &Session<F>) -> FsResult<Arc<NodePin<F::Node>>> {
        Ok(Arc::new(NodePin {
            entry: OnceLock::new(),
            _charge: session.reserve_references(1)?,
        }))
    }

    /// A reply may be lost even after the downstream edit committed. Keep the
    /// published lookup until forget or teardown; never guess at reply delivery.
    pub(super) fn publish_lookup(&self, slot: Arc<NodePin<F::Node>>, entry: Entry<F::Node>) {
        let ino = self.inode(entry.id);
        let mut index = lock(&self.indexes);
        if let Some(existing) = index.inodes.get_mut(&ino) {
            // At numeric exhaustion pin conservatively until teardown, never wrap.
            existing.count = existing.count.saturating_add(1);
            drop(index);
            return;
        }
        assert!(
            slot.entry.set(entry).is_ok(),
            "lookup reservation used twice"
        );
        index.inodes.insert(
            ino,
            Lookup {
                pin: slot,
                count: 1,
            },
        );
    }

    pub(super) fn forget(&self, ino: INodeNo, count: u64) -> FsResult<()> {
        let retired = {
            let mut index = lock(&self.indexes);
            let entry = index.inodes.get_mut(&ino).ok_or(FsError::StaleBinding)?;
            if entry.count == u64::MAX {
                return Ok(());
            }
            entry.count = entry
                .count
                .checked_sub(count)
                .ok_or(FsError::StaleBinding)?;
            if entry.count == 0 {
                index.inodes.remove(&ino)
            } else {
                None
            }
        };
        // Dropping Node may run downstream code, so do it without the lock.
        drop(retired);
        Ok(())
    }

    pub(super) fn reserve_open(
        &self, session: &Session<F>, references: usize,
    ) -> FsResult<PendingOpen<F>> {
        let charge = session.reserve_references(references)?;
        let raw = next(&mut lock(&self.indexes).next_handle)?;
        Ok(PendingOpen {
            id: FileHandle(raw),
            slot: Arc::new(OpenSlot {
                record: OnceLock::new(),
                _charge: charge,
            }),
        })
    }

    pub(super) fn publish_open(
        &self, pending: PendingOpen<F>, record: OpenRecord<F>,
    ) -> FileHandle {
        let PendingOpen { id, slot } = pending;
        assert!(
            slot.record.set(record).is_ok(),
            "open reservation used twice"
        );
        let old = lock(&self.indexes).opens.insert(id, slot);
        assert!(old.is_none(), "a file handle was reused");
        id
    }

    pub(super) fn opened(
        &self, ino: INodeNo, fh: FileHandle, kind: Option<NodeKind>,
    ) -> FsResult<Arc<OpenSlot<F>>> {
        let index = lock(&self.indexes);
        let slot = index.opens.get(&fh).ok_or(FsError::BadHandle)?;
        check_open(ino, kind, slot.record())?;
        Ok(Arc::clone(slot))
    }

    pub(super) fn release(&self, ino: INodeNo, fh: FileHandle, kind: NodeKind) -> FsResult<()> {
        let retired = {
            let mut index = lock(&self.indexes);
            let slot = index.opens.get(&fh).ok_or(FsError::BadHandle)?;
            check_open(ino, Some(kind), slot.record())?;
            index.opens.remove(&fh)
        };
        drop(retired);
        Ok(())
    }

    pub(super) fn next_cookie(&self) -> FsResult<u64> {
        next(&mut lock(&self.indexes).next_cookie)
    }
}

fn check_open<F: Filesystem>(
    ino: INodeNo, kind: Option<NodeKind>, record: &OpenRecord<F>,
) -> FsResult<()> {
    if record.ino != ino || kind.is_some_and(|kind| record.entry.attrs.kind != kind) {
        return Err(FsError::BadHandle);
    }
    Ok(())
}

fn next(id: &mut Option<u64>) -> FsResult<u64> {
    let value = id.ok_or(FsError::ResourceLimit)?;
    // getdents/seekdir cookies share signed userspace offsets. Neither id space
    // recycles; no old request can accidentally alias a newly issued id.
    *id = value
        .checked_add(1)
        .filter(|next| i64::try_from(*next).is_ok());
    Ok(value)
}

pub(super) fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}
