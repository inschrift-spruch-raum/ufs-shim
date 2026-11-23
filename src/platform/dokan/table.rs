use std::collections::HashMap;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::session::{Reservation, Session};
use crate::{
    AccessIntent, Authorization, ClientLease, Entry, Filesystem, FsError, FsResult, LinkId, NodeId,
    Opened, PreparedUnlink,
};

pub(super) type OpenId = NonZeroU64;
type Binding = (LinkId, NodeId);
type Ticket = Box<dyn PreparedUnlink>;

pub(super) struct Open<F: Filesystem> {
    pub(super) entry: Entry<F::Node>,
    pub(super) handle: F::Handle,
    pub(super) rights: AccessIntent,
    pub(super) lists: Mutex<NativeLists>,
    admission: Mutex<Option<ClientLease>>,
    foreground_ended: AtomicBool,
    _reference: Reservation,
}

/// The DLL retains a `DirList` across paginated replies, including after the
/// `FindFiles` callback returns. There is no post-reply callback for its swap.
#[derive(Default)]
pub(super) struct NativeLists {
    current: Vec<Reservation>,
    previous: Vec<Reservation>,
}

impl NativeLists {
    pub(super) fn publish(&mut self, charges: Vec<Reservation>) {
        self.previous = std::mem::replace(&mut self.current, charges);
    }
}

impl<F: Filesystem> Open<F> {
    pub(super) fn foreground_ended(&self) -> bool {
        self.foreground_ended.load(Ordering::Acquire)
    }

    fn end_foreground(&self) {
        self.foreground_ended.store(true, Ordering::Release);
        let admission = lock(&self.admission).take();
        drop(admission);
    }

    pub(super) fn evidence(&self) -> Authorization {
        Authorization::Opened {
            node: self.entry.id,
            link: self.entry.link,
            granted: self.rights,
        }
    }
}

pub(super) struct Table<F: Filesystem> {
    slots: Mutex<Slots<F>>,
    /// Serializes approval/revocation/publication, but never gives a callback
    /// the table lock while calling user code or dropping user-owned resources.
    dispositions: Mutex<()>,
}

struct Slots<F: Filesystem> {
    next: Option<OpenId>,
    reserved: usize,
    records: HashMap<OpenId, Slot<F>>,
}

struct Slot<F: Filesystem> {
    open: Option<Arc<Open<F>>>,
    binding: Option<Binding>,
    initial: Option<Ticket>,
    disposition: Option<Ticket>,
    published: bool,
    _reservation: Reservation,
}

pub(super) struct Pending<'a, F: Filesystem> {
    table: &'a Table<F>,
    id: OpenId,
    charges: Option<(Reservation, Reservation)>,
}

impl<F: Filesystem> Table<F> {
    pub(super) fn new() -> Self {
        Self {
            slots: Mutex::new(Slots {
                next: Some(NonZeroU64::MIN),
                reserved: 0,
                records: HashMap::new(),
            }),
            dispositions: Mutex::new(()),
        }
    }

    pub(super) fn reserve(&self, session: &Session<F>) -> FsResult<Pending<'_, F>> {
        let charges = (
            session.reserve_references(1)?,
            session.reserve_references(1)?,
        );
        let mut slots = lock(&self.slots);
        let id = slots.next.ok_or(FsError::ResourceLimit)?;
        let count = slots
            .reserved
            .checked_add(1)
            .ok_or(FsError::ResourceLimit)?;
        slots
            .records
            .try_reserve(count)
            .map_err(|_| FsError::ResourceLimit)?;
        slots.reserved = count;
        slots.next = id.get().checked_add(1).and_then(NonZeroU64::new);
        Ok(Pending {
            table: self,
            id,
            charges: Some(charges),
        })
    }

    pub(super) fn get(&self, id: OpenId) -> FsResult<Arc<Open<F>>> {
        lock(&self.slots)
            .records
            .get(&id)
            .and_then(|s| s.open.clone())
            .ok_or(FsError::BadHandle)
    }

    pub(super) fn disposition_gate(&self) -> MutexGuard<'_, ()> {
        lock(&self.dispositions)
    }

    pub(super) fn set_delete(
        &self, id: OpenId, delete: bool, prepare: impl FnOnce() -> FsResult<Ticket>,
    ) -> FsResult<()> {
        let _operation = self.disposition_gate();
        let removed = {
            let mut slots = lock(&self.slots);
            let slot = slots.records.get_mut(&id).ok_or(FsError::BadHandle)?;
            if slot.binding.is_none() {
                return Err(FsError::AccessDenied);
            }
            if delete {
                if slot.published {
                    return Err(FsError::StaleBinding);
                }
                if slot.disposition.is_some() {
                    return Ok(());
                }
                None
            } else {
                slot.disposition.take()
            }
        };
        drop(removed);
        if delete {
            let ticket = prepare()?;
            let mut slots = lock(&self.slots);
            slots
                .records
                .get_mut(&id)
                .expect("disposition pins the slot")
                .disposition = Some(ticket);
        }
        Ok(())
    }

    pub(super) fn cleanup(&self, id: OpenId, delete: bool) -> FsResult<()> {
        let _operation = self.disposition_gate();
        let opened = self.get(id)?;
        opened.end_foreground();
        if !delete {
            return Ok(());
        }
        let binding = opened
            .entry
            .link
            .map(|link| (link, opened.entry.id))
            .ok_or(FsError::Io)?;
        let ticket = {
            let mut slots = lock(&self.slots);
            if slots.records.get(&id).is_some_and(|s| s.published) {
                return Ok(());
            }
            let ticket = slots
                .records
                .values_mut()
                .filter(|s| s.binding == Some(binding))
                .find_map(|s| s.initial.take().or_else(|| s.disposition.take()))
                .ok_or(FsError::Io)?;
            for slot in slots
                .records
                .values_mut()
                .filter(|s| s.binding == Some(binding))
            {
                slot.published = true;
            }
            ticket
        };
        ticket.publish();
        self.remove_tickets(binding);
        self.prune(Some(binding), id);
        Ok(())
    }

    pub(super) fn close(&self, id: OpenId) {
        let _operation = self.disposition_gate();
        let (opened, binding, remaining) = {
            let mut slots = lock(&self.slots);
            let Some(slot) = slots.records.get_mut(&id) else {
                return;
            };
            let opened = slot.open.take();
            let binding = slot.binding;
            let remaining = binding.is_some()
                && slots
                    .records
                    .values()
                    .any(|s| s.binding == binding && s.open.is_some());
            (opened, binding, remaining)
        };
        if let Some(opened) = opened {
            opened.end_foreground();
            drop(opened);
        }
        if let Some(binding) = binding.filter(|_| !remaining) {
            self.remove_tickets(binding);
        }
        self.prune(binding, id);
    }

    fn remove_tickets(&self, binding: Binding) {
        loop {
            let ticket = lock(&self.slots)
                .records
                .values_mut()
                .filter(|s| s.binding == Some(binding))
                .find_map(|s| s.initial.take().or_else(|| s.disposition.take()));
            let Some(ticket) = ticket else {
                break;
            };
            drop(ticket);
        }
    }

    fn prune(&self, binding: Option<Binding>, id: OpenId) {
        lock(&self.slots).records.retain(|candidate, s| {
            (*candidate != id && (binding.is_none() || binding != s.binding))
                || s.open.is_some()
                || s.initial.is_some()
                || s.disposition.is_some()
        });
    }
}

impl<F: Filesystem> Pending<'_, F> {
    pub(super) fn publish(
        mut self, opened: Opened<F::Node, F::Handle>, rights: AccessIntent,
    ) -> OpenId {
        let (slot, reference) = self.charges.take().expect("one publish per pending slot");
        let Opened {
            entry,
            handle,
            admission,
            on_cleanup,
            ..
        } = opened;
        let binding = entry.link.map(|link| (link, entry.id));
        let open = Arc::new(Open {
            entry,
            handle,
            rights,
            lists: Mutex::default(),
            admission: Mutex::new(admission),
            foreground_ended: AtomicBool::new(false),
            _reference: reference,
        });
        let mut slots = lock(&self.table.slots);
        slots.reserved -= 1;
        slots.records.insert(
            self.id,
            Slot {
                open: Some(open),
                binding,
                initial: on_cleanup,
                disposition: None,
                published: false,
                _reservation: slot,
            },
        );
        self.id
    }
}

impl<F: Filesystem> Drop for Pending<'_, F> {
    fn drop(&mut self) {
        if self.charges.is_some() {
            lock(&self.table.slots).reserved -= 1;
        }
    }
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
