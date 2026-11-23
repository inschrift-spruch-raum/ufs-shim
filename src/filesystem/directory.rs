use std::num::{NonZeroU64, NonZeroUsize};

use super::address::{Entry, Name};

/// Allowance for the extra state kept alive by one downstream view.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScanBudget {
    pub max_items: NonZeroUsize,
    pub max_bytes: NonZeroUsize,
}

/// Resume strictly after one delivered item in a specific scan view.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct DirCursor {
    pub scan: NonZeroU64,
    pub position: NonZeroU64,
}

#[derive(Debug)]
pub struct StartedScan<N, S> {
    pub scan: S,
    pub directory: Entry<N>,
    /// The parent as captured by the view; the root is its own parent.
    pub parent: Entry<N>,
}

#[derive(Clone, Debug)]
pub struct DirItem<N> {
    pub name: Name,
    pub entry: Entry<N>,
    pub after: DirCursor,
}

#[derive(Clone, Debug)]
pub struct DirPage<N> {
    pub items: Vec<DirItem<N>>,
    /// True only once the view is exhausted, not due to a resource limit.
    pub eof: bool,
}
