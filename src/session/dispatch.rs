use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

#[cfg(any(
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
))]
use crate::ScanBudget;
#[cfg(any(
    test,
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
))]
use crate::{
    AccessMode, Authorization, DispatchPolicy, FsError, FsResult, RequestClass, RequestContext,
    RequestIdentity,
};
use crate::{Config, Filesystem, MountLimits};
#[cfg(any(
    test,
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
))]
use std::{
    num::NonZeroU64,
    sync::atomic::{AtomicBool, Ordering},
};

/// A fresh gate and resource ledger for one candidate's native session.
pub(crate) struct Session<F> {
    shared: Arc<Dispatch>,
    #[cfg(any(
        test,
        all(target_os = "linux", feature = "platform-fuser"),
        all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
    ))]
    callbacks: Callbacks<F>,
    #[cfg(not(any(
        test,
        all(target_os = "linux", feature = "platform-fuser"),
        all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
    )))]
    filesystem_type: std::marker::PhantomData<Arc<F>>,
}

#[cfg(any(
    test,
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
))]
struct Callbacks<F> {
    filesystem: Arc<F>,
    config: Arc<Config>,
    serial: Mutex<()>,
    degraded: AtomicBool,
}

impl<F: Filesystem> Session<F> {
    pub(crate) fn new(filesystem: Arc<F>, config: Arc<Config>) -> Self {
        let shared = Arc::new(Dispatch::new(config.limits));
        #[cfg(not(any(
            test,
            all(target_os = "linux", feature = "platform-fuser"),
            all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
        )))]
        drop((filesystem, config));
        Self {
            shared,
            #[cfg(any(
                test,
                all(target_os = "linux", feature = "platform-fuser"),
                all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
            ))]
            callbacks: Callbacks {
                filesystem,
                config,
                serial: Mutex::new(()),
                degraded: AtomicBool::new(false),
            },
            #[cfg(not(any(
                test,
                all(target_os = "linux", feature = "platform-fuser"),
                all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
            )))]
            filesystem_type: std::marker::PhantomData,
        }
    }

    pub(crate) fn is_serving(&self) -> bool {
        lock(&self.shared.state).phase == Phase::Serving
    }

    pub(crate) fn close_application_gate(&self) {
        let mut state = lock(&self.shared.state);
        if state.phase != Phase::Closed {
            state.phase = Phase::Stopping;
        }
    }

    /// A definitively rejected stop leaves the same native session in service.
    pub(crate) fn resume_after_rejected_stop(&self) {
        let mut state = lock(&self.shared.state);
        debug_assert_eq!(state.phase, Phase::Stopping);
        state.phase = Phase::Serving;
    }

    /// Only call after the native owner has exited and released its tables.
    pub(crate) fn try_finish(&self) -> bool {
        let mut state = lock(&self.shared.state);
        state.phase = Phase::Closed;
        state.drained()
    }

    /// Called on the control side after native exit, never from a callback.
    pub(crate) fn finish(&self) {
        let mut state = lock(&self.shared.state);
        state.phase = Phase::Closed;
        drop(
            self.shared
                .changed
                .wait_while(state, |s| !s.drained())
                .unwrap_or_else(PoisonError::into_inner),
        );
    }
}

#[cfg(any(
    test,
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
))]
impl<F: Filesystem> Session<F> {
    pub(crate) fn config(&self) -> &Config {
        &self.callbacks.config
    }

    /// Do not admit further mutations after an inconsistent commit or reply.
    pub(crate) fn mark_degraded(&self) {
        self.callbacks.degraded.store(true, Ordering::Release);
    }

    /// The adapter publishes readiness after handshake and before its first
    /// application dispatch. A stop racing with readiness must not reopen it.
    pub(crate) fn mark_ready(&self) -> FsResult<()> {
        let mut state = lock(&self.shared.state);
        match state.phase {
            Phase::Preparing | Phase::Serving => {
                state.phase = Phase::Serving;
                Ok(())
            }
            Phase::Stopping | Phase::Closed => Err(FsError::Io),
        }
    }

    /// Takes an in-flight reference through reply completion, not just the call.
    pub(crate) fn enter(
        &self, identity: Option<RequestIdentity>, authorization: Authorization, class: RequestClass,
    ) -> FsResult<Request<'_, F>> {
        let mut state = lock(&self.shared.state);
        let allowed = match class {
            RequestClass::Management => state.phase != Phase::Closed,
            RequestClass::Application | RequestClass::PagingIo => state.phase == Phase::Serving,
        };
        if !allowed {
            return Err(FsError::Io);
        }
        let id = state.next_id.ok_or(FsError::ResourceLimit)?;
        state.in_flight = state
            .in_flight
            .checked_add(1)
            .ok_or(FsError::ResourceLimit)?;
        state.next_id = id.get().checked_add(1).and_then(NonZeroU64::new);
        Ok(Request {
            session: self,
            context: RequestContext::new(id, identity, authorization, class),
        })
    }
}

#[cfg(any(
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
))]
impl<F: Filesystem> Session<F> {
    pub(crate) fn check_io_size(&self, bytes: usize) -> FsResult<()> {
        if bytes > self.config().limits.request_bytes.get() {
            return Err(FsError::ResourceLimit);
        }
        Ok(())
    }

    pub(crate) fn reserve_references(&self, count: usize) -> FsResult<Reservation> {
        self.shared.reserve([count, 0, 0, 0, 0])
    }

    pub(crate) fn reserve_view(&self, budget: ScanBudget) -> FsResult<Reservation> {
        self.shared
            .reserve([0, budget.max_items.get(), budget.max_bytes.get(), 0, 0])
    }

    pub(crate) fn reserve_native_scan(&self, items: usize, bytes: usize) -> FsResult<Reservation> {
        self.shared.reserve([0, 0, 0, items, bytes])
    }
}

#[cfg(any(
    test,
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
))]
pub(crate) struct Request<'a, F> {
    session: &'a Session<F>,
    context: RequestContext,
}

#[cfg(any(
    test,
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
))]
impl<F: Filesystem> Request<'_, F> {
    /// The caller selects mutation before the call, including an open disposition
    /// or attribute update that can have side effects. Lock scope excludes reply
    /// emission and dropping the in-flight reference.
    pub(crate) fn call<T>(
        &self, mutates: bool, action: impl FnOnce(&F, &RequestContext) -> FsResult<T>,
    ) -> FsResult<T> {
        if mutates && self.session.config().options().mode == AccessMode::ReadOnly {
            return Err(FsError::ReadOnly);
        }
        let _turn = (self.context.class() != RequestClass::Management
            && self.session.config().options().dispatch == DispatchPolicy::Serial)
            .then(|| {
                self.session
                    .callbacks
                    .serial
                    .lock()
                    .map_err(|_| FsError::Degraded)
            })
            .transpose()?;
        if mutates && self.session.callbacks.degraded.load(Ordering::Acquire) {
            return Err(FsError::Degraded);
        }
        let result = action(&self.session.callbacks.filesystem, &self.context);
        if matches!(result, Err(FsError::Degraded)) {
            self.session.mark_degraded();
        }
        result
    }
}

#[cfg(any(
    test,
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
))]
impl<F> Drop for Request<'_, F> {
    fn drop(&mut self) {
        let mut state = lock(&self.session.shared.state);
        state.in_flight -= 1;
        if state.drained() {
            self.session.shared.changed.notify_all();
        }
    }
}

#[cfg(any(
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
))]
/// Released with the resource it was reserved for, even on failed callbacks.
pub(crate) struct Reservation {
    shared: Arc<Dispatch>,
    charge: Usage,
}

#[cfg(any(
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
))]
impl Drop for Reservation {
    fn drop(&mut self) {
        let mut state = lock(&self.shared.state);
        for (used, charge) in state.usage.iter_mut().zip(self.charge) {
            *used -= charge;
        }
        if state.drained() {
            self.shared.changed.notify_all();
        }
    }
}

// References, view items/bytes, native projection items/bytes, respectively.
type Usage = [usize; 5];

struct Dispatch {
    state: Mutex<State>,
    changed: Condvar,
    #[cfg(any(
        all(target_os = "linux", feature = "platform-fuser"),
        all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
    ))]
    limits: Usage,
}

impl Dispatch {
    fn new(limits: MountLimits) -> Self {
        #[cfg(not(any(
            all(target_os = "linux", feature = "platform-fuser"),
            all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
        )))]
        let _ = limits;
        Self {
            state: Mutex::new(State {
                phase: Phase::Preparing,
                in_flight: 0,
                #[cfg(any(
                    test,
                    all(target_os = "linux", feature = "platform-fuser"),
                    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
                ))]
                next_id: Some(NonZeroU64::MIN),
                usage: [0; 5],
            }),
            changed: Condvar::new(),
            #[cfg(any(
                all(target_os = "linux", feature = "platform-fuser"),
                all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
            ))]
            limits: [
                limits.live_refs.get(),
                limits.view_items.get(),
                limits.view_bytes.get(),
                limits.native_scan_items.get(),
                limits.native_scan_bytes.get(),
            ],
        }
    }
}

#[cfg(any(
    all(target_os = "linux", feature = "platform-fuser"),
    all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
))]
impl Dispatch {
    fn reserve(self: &Arc<Self>, charge: Usage) -> FsResult<Reservation> {
        let mut state = lock(&self.state);
        if state.phase == Phase::Closed {
            return Err(FsError::Io);
        }
        for ((used, add), limit) in state.usage.into_iter().zip(charge).zip(self.limits) {
            if add > limit - used {
                return Err(FsError::ResourceLimit);
            }
        }
        for (used, add) in state.usage.iter_mut().zip(charge) {
            *used += add;
        }
        Ok(Reservation {
            shared: Arc::clone(self),
            charge,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Preparing,
    Serving,
    Stopping,
    Closed,
}

struct State {
    phase: Phase,
    in_flight: usize,
    #[cfg(any(
        test,
        all(target_os = "linux", feature = "platform-fuser"),
        all(windows, any(feature = "platform-winfsp", feature = "platform-dokan"))
    ))]
    next_id: Option<NonZeroU64>,
    usage: Usage,
}

impl State {
    fn drained(&self) -> bool {
        self.in_flight == 0 && self.usage == [0; 5]
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
