use std::num::NonZeroUsize;

use crate::config::Config;

use super::address::{Entry, NodeAddress, Target};
use super::context::RequestContext;
use super::directory::{DirCursor, DirPage, ScanBudget, StartedScan};
use super::error::{FsError, FsResult};
use super::io::{ReadOutcome, SyncLevel, SyncReceipt, SyncTarget, WriteIntent, WriteOutcome};
use super::metadata::{AttributePatch, Attributes, SpaceInfo};
use super::namespace::{NamespaceEdit, NamespaceResult};
use super::open::{OpenIntent, Opened, PreparedUnlink};

/// Filesystem semantics shared by the Windows and Linux adapters.
///
/// Implementations own name resolution, object and open lifetimes, authorization,
/// and atomic modifications. Calls are synchronous. Unless dispatch is serial,
/// requests may enter concurrently. No native handle, reply, or buffer is owned
/// by an implementation after a call returns.
pub trait Filesystem: Send + Sync + 'static {
    /// A clonable reference to a live object, independent of name and open state.
    type Node: Clone + Send + Sync + 'static;
    /// One authorized open; distinct from its foreground sharing permission.
    type Handle: Send + Sync + 'static;
    /// Stable, bounded view of one open directory.
    type DirScan: Send + Sync + 'static;

    /// Supply geometry and supported capabilities, and optionally tighten limits.
    /// Called once by the mount, before it starts any native session. Reject
    /// existing names which violate the portable profile or the declared maximum;
    /// the adapter cannot silently hide incompatible names.
    ///
    /// # Errors
    /// Return a failure if the implementation cannot be prepared for mounting.
    fn init(&mut self, config: &mut Config) -> FsResult<()>;

    /// Read a consistent entry, including by an open whose name no longer exists.
    ///
    /// # Errors
    /// Return errors for missing names, invalid references, or denied inspection.
    fn inspect(
        &self, context: &RequestContext, target: Target<'_, Self::Node, Self::Handle>,
    ) -> FsResult<Entry<Self::Node>>;

    /// Authorize and perform the disposition, initial allocation, and optional
    /// deletion reservation as a unit. Return the actual outcome and its entry.
    ///
    /// # Errors
    /// Return an error when any condition cannot be met, without partial changes.
    fn open(
        &self, context: &RequestContext, address: NodeAddress<'_, Self::Node>, intent: &OpenIntent,
    ) -> FsResult<Opened<Self::Node, Self::Handle>>;

    /// Create a name without opening it, immediately unlink a name, or rename.
    /// Rename preserves the binding identity and verifies preconditions at commit.
    ///
    /// # Errors
    /// Return an error if the edit cannot commit; the default is read-only.
    fn edit_namespace(
        &self, _context: &RequestContext, _edit: NamespaceEdit<'_, Self::Node>,
    ) -> FsResult<NamespaceResult<Self::Node>> {
        Err(FsError::ReadOnly)
    }

    /// Approve and reserve deletion of the binding held by this particular open.
    /// While reserved, new named opens fail with `DeletePending`. Conflicting
    /// moves, replacements, and inserts into a pending directory are refused.
    ///
    /// # Errors
    /// Return a failure if the reservation cannot be made; by default unsupported.
    fn prepare_unlink(
        &self, _context: &RequestContext, _opened: &Self::Handle,
    ) -> FsResult<Box<dyn PreparedUnlink>> {
        Err(FsError::Unsupported)
    }

    /// Apply a single atomic metadata, EOF, or allocation update.
    ///
    /// # Errors
    /// Return a failure if the patch cannot commit; the default is read-only.
    fn set_attrs(
        &self, _context: &RequestContext, _target: Target<'_, Self::Node, Self::Handle>,
        _patch: &AttributePatch,
    ) -> FsResult<Attributes> {
        Err(FsError::ReadOnly)
    }

    /// Read at a byte offset. Return a full buffer except at EOF; holes read as
    /// zero and a zero-length request does not report EOF.
    ///
    /// # Errors
    /// Return a failure if the read or its authorization cannot be satisfied.
    fn read(
        &self, context: &RequestContext, opened: &Self::Handle, offset: u64, out: &mut [u8],
    ) -> FsResult<ReadOutcome>;

    /// Resolve append/EOF and commit the whole effective range and its attributes
    /// atomically. Append with `KeepEof` writes zero bytes.
    ///
    /// # Errors
    /// Return a failure without an ordinary partial commit. The default is read-only.
    fn write(
        &self, _context: &RequestContext, _opened: &Self::Handle, _intent: WriteIntent,
        _data: &[u8],
    ) -> FsResult<WriteOutcome> {
        Err(FsError::ReadOnly)
    }

    /// Begin a stable directory view and keep any retained state within its budget.
    ///
    /// # Errors
    /// Return a failure if the open is not a directory or the view will not fit.
    fn begin_scan(
        &self, context: &RequestContext, opened: &Self::Handle, budget: ScanBudget,
    ) -> FsResult<StartedScan<Self::Node, Self::DirScan>>;

    /// Resume after a cursor from this view. Preserve UTF-8 byte ordering;
    /// an empty page must be the true end of the view.
    ///
    /// # Errors
    /// Return an error for invalid cursors, limits, or an unreadable view.
    fn read_dir(
        &self, context: &RequestContext, scan: &Self::DirScan, after: Option<DirCursor>,
        limit: NonZeroUsize,
    ) -> FsResult<DirPage<Self::Node>>;

    /// Check write errors or reach the requested persistence scope. Neither
    /// operation drops an open. Only a real barrier can return `Stable`.
    ///
    /// # Errors
    /// Return an error if the check or barrier fails.
    fn sync(
        &self, context: &RequestContext, target: SyncTarget<'_, Self::Handle>, level: SyncLevel,
    ) -> FsResult<SyncReceipt>;

    /// Observe this volume's capacity, including any caller-specific restriction.
    ///
    /// # Errors
    /// Return an error when it cannot be obtained or reported to this caller.
    fn space(&self, context: &RequestContext) -> FsResult<SpaceInfo>;
}
